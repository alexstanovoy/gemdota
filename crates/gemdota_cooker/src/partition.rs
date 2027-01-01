//! Deterministic Pack v13 logical bucket partitioning, sub-bundle splitting,
//! hero shared-asset deduplication, cooked `ScreenPlan` generation, and `G45` audit.
use std::collections::{BTreeMap, BTreeSet};

use dotaoss_proto::{MapId, Team};
use gemdota_assets::{
    BootDescriptor, BucketId, BucketRole, EncodedStore, HeroBuckets, Id, Kind, Link, MapBuckets,
    MatchDescriptor, Pack, PartitionLayout, SceneBuckets, Screen, ScreenPlan, TemplateId,
    UiParticleBucket, UnitBucket, Writer,
};

use crate::{Error, Result};

/// Maximum raw size of a single sub-bundle before splitting into parallel chunks so
/// 4–8 native threads or 4 Web Workers can pipeline fetch/verify/decode cleanly.
pub const SUB_BUNDLE_RAW_TARGET: u64 = 36 << 20;

/// Maximum raw size for incrementally spawned unit groups (`UnitsNeutrals`, `UnitsExtras`),
/// sized to hold the largest single neutral tier closure (~25 MiB) atomically while staying >3x
/// `MAX_ZSTD_WINDOW` (8 MiB) for full compression and bounding mid-match arena repack copies.
pub const INCREMENTAL_UNIT_RAW_TARGET: u64 = 26 << 20;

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
    /// Stable asset-path / logical key -> `match_core` root entry IDs.
    pub match_core: BTreeMap<String, BTreeSet<Id>>,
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
    /// Entry ID -> digest-free canonical path/key populated by [`crate::Plan`] so multi-chunk
    /// bucket layout and oversized-group splits never depend on BLAKE3 `Id` digest order.
    pub entry_keys: BTreeMap<Id, String>,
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

    /// Register a `match_core` root under a stable logical asset path / key.
    pub fn insert_match_core(&mut self, key: impl Into<String>, root: Id) {
        self.match_core.entry(key.into()).or_default().insert(root);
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
    for neutral in &dotaoss_core::NEUTRALS {
        let role = if neutral.kind == dotaoss_core::NeutralKind::Roshan {
            BucketRole::UnitsRoshan
        } else {
            BucketRole::UnitsNeutrals
        };
        groups.insert(neutral.unit.to_owned(), role);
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
            for (_, roster) in dotaoss_core::rosters_of(camp) {
                for &kind in roster.creeps {
                    names.insert(kind.neutral().unit.to_owned());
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
    entry_keys: &'a BTreeMap<Id, String>,
}

impl<'a> GraphView<'a> {
    fn from_writer(writer: &'a Writer, entry_keys: &'a BTreeMap<Id, String>) -> Self {
        let mut refs = BTreeMap::new();
        let mut raw_bytes = BTreeMap::new();
        for (id, deps) in writer.entries_graph() {
            if let Some(deps) = deps {
                refs.insert(id, deps);
                raw_bytes.insert(id, writer.entry_raw_bytes(id).unwrap_or(0));
            }
        }
        Self {
            refs,
            raw_bytes,
            entry_keys,
        }
    }

    fn order_key(&self, id: Id) -> (Kind, &str, Id) {
        (
            id.kind(),
            self.entry_keys.get(&id).map_or("", String::as_str),
            id,
        )
    }

    fn closure_where(
        &self,
        seeds: impl IntoIterator<Item = Id>,
        mut allow: impl FnMut(Id) -> bool,
    ) -> BTreeSet<Id> {
        let mut visited = BTreeSet::new();
        let mut stack: Vec<Id> = Vec::new();
        for id in seeds {
            if self.refs.contains_key(&id) && allow(id) && visited.insert(id) {
                stack.push(id);
            }
        }
        while let Some(id) = stack.pop() {
            if let Some(&deps) = self.refs.get(&id) {
                for &dep in deps {
                    if self.refs.contains_key(&dep) && allow(dep) && visited.insert(dep) {
                        stack.push(dep);
                    }
                }
            }
        }
        visited
    }

    fn closure_excluding(
        &self,
        seeds: impl IntoIterator<Item = Id>,
        excluded: &BTreeSet<Id>,
    ) -> BTreeSet<Id> {
        self.closure_where(seeds, |id| !excluded.contains(&id))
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

struct GroupedSpec<'a, G> {
    primary: &'a BTreeSet<Id>,
    pinned_first: &'a [Id],
    seed_groups: G,
    limit: u64,
}

struct DraftEmitter<'a> {
    drafts: Vec<DraftBucket>,
    graph: &'a GraphView<'a>,
}

impl<'a> DraftEmitter<'a> {
    fn new(graph: &'a GraphView<'a>) -> Self {
        Self {
            drafts: Vec::new(),
            graph,
        }
    }

    fn emit_chunks(
        &mut self,
        role: BucketRole,
        base_name: &str,
        chunks: Vec<Vec<Id>>,
        extra_set: BTreeSet<Id>,
    ) -> Vec<BucketId> {
        let extra_vec: Vec<Id> = extra_set.into_iter().collect();
        let chunks = if chunks.is_empty() {
            if extra_vec.is_empty() {
                return Vec::new();
            }
            vec![Vec::new()]
        } else {
            chunks
        };
        let multi = chunks.len() > 1;
        let mut ids = Vec::with_capacity(chunks.len());
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let bid = BucketId(self.drafts.len() as u16);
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
            self.drafts.push(DraftBucket {
                role,
                name,
                primary: chunk,
                extra: chunk_extra,
                deps: Vec::new(),
            });
            ids.push(bid);
        }
        ids
    }

    fn emit_group(
        &mut self,
        role: BucketRole,
        base_name: &str,
        primary_set: BTreeSet<Id>,
        extra_set: BTreeSet<Id>,
        split_target: Option<u64>,
    ) -> Vec<BucketId> {
        if primary_set.is_empty() && extra_set.is_empty() {
            return Vec::new();
        }
        let mut ordered: Vec<Id> = primary_set.into_iter().collect();
        ordered.sort_by_key(|&id| self.graph.order_key(id));
        let chunks: Vec<Vec<Id>> = match split_target {
            Some(limit) if !ordered.is_empty() => split_entries_by_raw(&ordered, self.graph, limit),
            _ => vec![ordered],
        };
        self.emit_chunks(role, base_name, chunks, extra_set)
    }

    fn emit_grouped<G, I>(
        &mut self,
        role: BucketRole,
        base_name: &str,
        spec: GroupedSpec<'_, G>,
        extra_set: BTreeSet<Id>,
    ) -> Vec<BucketId>
    where
        G: IntoIterator<Item = I>,
        I: IntoIterator<Item = Id>,
    {
        let chunks = split_grouped_entries_by_raw(spec, self.graph);
        self.emit_chunks(role, base_name, chunks, extra_set)
    }
}

/// Partition every present entry in `writer` deterministically into Pack v13 logical buckets,
/// cooked `ScreenPlan`s, and direct lookup tables, enforcing 0 orphans and 1.0x fetch amplification.
pub fn build_partition_layout(writer: &Writer, roots: &PartitionRoots) -> Result<PartitionLayout> {
    let graph = GraphView::from_writer(writer, &roots.entry_keys);
    let mut claimed: BTreeSet<Id> = BTreeSet::new();
    let mut emitter = DraftEmitter::new(&graph);

    // 1. `boot`
    let mut boot_seeds = roots.boot.clone();
    if let Some(bd) = roots.boot_descriptor {
        boot_seeds.insert(bd.id());
    }
    let boot_entries = graph.closure_excluding(boot_seeds, &claimed);
    let mut menu_safe_set: BTreeSet<Id> = boot_entries.clone();
    claimed.extend(boot_entries.iter().copied());
    let boot_bids = emitter.emit_group(
        BucketRole::Boot,
        "boot",
        boot_entries,
        BTreeSet::new(),
        None,
    );

    // 2. `fonts_fallback`
    let fb_entries = graph.closure_excluding(roots.fonts_fallback.iter().copied(), &claimed);
    claimed.extend(fb_entries.iter().copied());
    let fonts_fallback_bids = emitter.emit_group(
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
    let menu_bids = emitter.emit_group(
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
    let hud_icons_bids = emitter.emit_group(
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
    let settings_bids = emitter.emit_group(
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
    let _ui_extras_bids = emitter.emit_group(
        BucketRole::UiExtras,
        "ui_extras",
        ui_extras_entries,
        BTreeSet::new(),
        Some(SUB_BUNDLE_RAW_TARGET),
    );

    // 6. `match_core` (base HUD/match assets + shared multi-hero / hero-core-unit entries)
    let mut match_core_seeds: BTreeSet<Id> = roots
        .match_core
        .values()
        .flat_map(|ids| ids.iter().copied())
        .collect();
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
    let mut non_summon_templates_by_role: BTreeMap<BucketRole, Vec<&BTreeSet<Id>>> =
        BTreeMap::new();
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
        non_summon_templates_by_role
            .entry(role)
            .or_default()
            .push(tpl_roots);
    }
    let t0_unit_ids: BTreeSet<Id> = graph.closure_excluding(
        non_summon_unit_seeds
            .iter()
            .filter(|&(&role, _)| matches!(role, BucketRole::UnitsCommon | BucketRole::UnitsLane))
            .flat_map(|(_, s)| s.iter().copied()),
        &pre_hero_claimed,
    );
    let late_unit_ids: BTreeSet<Id> = graph.closure_excluding(
        non_summon_unit_seeds
            .iter()
            .filter(|&(&role, _)| {
                matches!(role, BucketRole::UnitsNeutrals | BucketRole::UnitsRoshan)
            })
            .flat_map(|(_, s)| s.iter().copied()),
        &pre_hero_claimed,
    );
    let core_unit_ids: BTreeSet<Id> = t0_unit_ids.union(&late_unit_ids).copied().collect();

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
    let mut promote_from_map: BTreeSet<Id> = BTreeSet::new();
    let mut promote_from_t0_units: BTreeSet<Id> = BTreeSet::new();
    let mut promote_from_late_units: BTreeSet<Id> = BTreeSet::new();
    let mut promote_from_heroes: BTreeSet<Id> = BTreeSet::new();
    let mut shared_by_few: BTreeSet<Id> = BTreeSet::new();
    let mut shared_ids: Vec<Id> = users_of.keys().copied().collect();
    shared_ids.sort_by_key(|&id| graph.order_key(id));
    for id in shared_ids {
        let users = &users_of[&id];
        if promote_to_match_core.contains(&id) {
            continue;
        }
        if core_unit_ids.contains(&id) || all_map_entries.contains(&id) {
            let sub = graph.closure_excluding([id], &pre_hero_claimed);
            if all_map_entries.contains(&id) {
                promote_from_map.insert(id);
            } else if t0_unit_ids.contains(&id) {
                promote_from_t0_units.insert(id);
            } else {
                promote_from_late_units.insert(id);
            }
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
            promote_from_heroes.insert(id);
            promote_to_match_core.extend(sub);
        } else if is_large {
            shared_by_few.extend(sub);
        }
    }
    match_core_entries.extend(promote_to_match_core);
    claimed.extend(match_core_entries.iter().copied());
    let match_core_groups = build_match_core_groups(
        roots,
        &graph,
        [
            promote_from_map,
            promote_from_t0_units,
            promote_from_late_units,
            promote_from_heroes,
        ],
    );
    let match_core_pinned: Vec<Id> = roots
        .match_descriptor
        .map(|md| md.id())
        .into_iter()
        .collect();
    let match_core_bids = emitter.emit_grouped(
        BucketRole::MatchCore,
        "match_core",
        GroupedSpec {
            primary: &match_core_entries,
            pinned_first: &match_core_pinned,
            seed_groups: match_core_groups,
            limit: SUB_BUNDLE_RAW_TARGET,
        },
        BTreeSet::new(),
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
    let map_common_bids = emitter.emit_group(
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
        emitter.emit_grouped(
            BucketRole::UnitsCommon,
            "units_common",
            GroupedSpec {
                primary: &units_common_entries,
                pinned_first: &[],
                seed_groups: non_summon_templates_by_role
                    .get(&BucketRole::UnitsCommon)
                    .into_iter()
                    .flatten()
                    .map(|seeds| seeds.iter().copied()),
                limit: SUB_BUNDLE_RAW_TARGET,
            },
            BTreeSet::new(),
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
        let chunk_limit = if role == BucketRole::UnitsNeutrals {
            INCREMENTAL_UNIT_RAW_TARGET
        } else {
            SUB_BUNDLE_RAW_TARGET
        };
        unit_role_bids.insert(
            role,
            emitter.emit_grouped(
                role,
                name,
                GroupedSpec {
                    primary: &entries,
                    pinned_first: &[],
                    seed_groups: non_summon_templates_by_role
                        .get(&role)
                        .into_iter()
                        .flatten()
                        .map(|seeds| seeds.iter().copied()),
                    limit: chunk_limit,
                },
                BTreeSet::new(),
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
    let map_demo_bids = emitter.emit_group(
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
    let map_dota_bids = emitter.emit_group(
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
        emitter.emit_group(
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
        let bids = emitter.emit_group(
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
        emitter.emit_group(BucketRole::Item, item, primary, extra, None);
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
        emitter.emit_grouped(
            BucketRole::UnitsExtras,
            "units_extras",
            GroupedSpec {
                primary: &extras_primary,
                pinned_first: &[],
                seed_groups: non_summon_templates_by_role
                    .get(&BucketRole::UnitsExtras)
                    .into_iter()
                    .flatten()
                    .map(|seeds| seeds.iter().copied()),
                limit: INCREMENTAL_UNIT_RAW_TARGET,
            },
            extras_extra,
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
        emitter.emit_group(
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
        let bids = emitter.emit_group(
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
        emitter.emit_group(
            BucketRole::Audio,
            &format!("audio_{}", sanitize_bucket_name(theme)),
            entries,
            BTreeSet::new(),
            Some(AUDIO_BUNDLE_RAW_TARGET),
        );
    }

    let mut drafts = emitter.drafts;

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
        .map(|d| gemdota_assets::BucketSpec {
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
            .map_or(u64::from(bucket.stored_len), |b| u64::from(b.stored_len));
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
        let mut match_roots: BTreeSet<Id> = roots
            .match_core
            .values()
            .flat_map(|ids| ids.iter().copied())
            .collect();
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

/// Group `match_core` sub-bundles by lifecycle and stable asset-path key order (t=0 HUD &
/// map/lane-shared entries first, then Hero Demo addon & on-demand particle closures and
/// multi-hero shared entries, then on-demand forms and late neutral/Roshan-shared entries)
/// without depending on BLAKE3 `Id` digests.
fn build_match_core_groups(
    roots: &PartitionRoots,
    graph: &GraphView<'_>,
    promoted_stages: [BTreeSet<Id>; 4],
) -> Vec<Vec<Id>> {
    let [from_map, from_t0_units, from_late_units, from_heroes] = promoted_stages;
    let mut groups: Vec<Vec<Id>> = Vec::new();
    let is_fx = |id: &Id| matches!(id.kind(), Kind::ParticleSet | Kind::SourceParticle);
    let push_filtered = |out: &mut Vec<Vec<Id>>, pred: &dyn Fn(&str, &Id) -> bool| {
        for (key, ids) in &roots.match_core {
            let mut matched: Vec<Id> = ids.iter().copied().filter(|id| pred(key, id)).collect();
            if !matched.is_empty() {
                matched.sort_by_key(|&id| graph.order_key(id));
                out.push(matched);
            }
        }
    };
    let push_stage = |out: &mut Vec<Vec<Id>>, stage: BTreeSet<Id>| {
        if !stage.is_empty() {
            let mut sorted: Vec<Id> = stage.into_iter().collect();
            sorted.sort_by_key(|&id| graph.order_key(id));
            out.push(sorted);
        }
    };

    // 1. Core t=0 match HUD images, UI particles, and map/t0-unit shared entries.
    push_filtered(&mut groups, &|key, id| {
        !is_fx(id) && !key.starts_with("hero_demo/") && !key.starts_with("form/")
    });
    for &(dash, set_id) in roots.ui_particles.values() {
        if !dash {
            groups.push(vec![set_id]);
        }
    }
    push_stage(&mut groups, from_map);
    push_stage(&mut groups, from_t0_units);

    // 2. Hero Demo addon icons/emoticons (kept off `match_core_0`), FX particles, and multi-hero shared.
    push_filtered(&mut groups, &|key, id| {
        !is_fx(id) && key.starts_with("hero_demo/")
    });
    push_filtered(&mut groups, &|_, id| is_fx(id));
    push_stage(&mut groups, from_heroes);

    // 3. On-demand unit forms and late neutral/Roshan-shared entries.
    push_filtered(&mut groups, &|key, id| {
        !is_fx(id) && key.starts_with("form/")
    });
    push_stage(&mut groups, from_late_units);
    groups
}

struct ChunkAcc {
    chunks: Vec<Vec<Id>>,
    cur: Vec<Id>,
    cur_bytes: u64,
    limit: u64,
}

impl ChunkAcc {
    fn new(limit: u64) -> Self {
        Self {
            chunks: Vec::new(),
            cur: Vec::new(),
            cur_bytes: 0,
            limit,
        }
    }

    fn flush(&mut self) {
        if !self.cur.is_empty() {
            self.chunks.push(std::mem::take(&mut self.cur));
            self.cur_bytes = 0;
        }
    }

    fn push_split(&mut self, ordered: &[Id], graph: &GraphView<'_>) {
        for &id in ordered {
            let sz = graph.raw_bytes.get(&id).copied().unwrap_or(0);
            if !self.cur.is_empty() && self.cur_bytes.saturating_add(sz) > self.limit {
                self.flush();
            }
            self.cur.push(id);
            self.cur_bytes = self.cur_bytes.saturating_add(sz);
        }
    }

    fn push_group(&mut self, local: Vec<Id>, keep_atomic: bool, graph: &GraphView<'_>) {
        if local.is_empty() {
            return;
        }
        let group_bytes: u64 = local
            .iter()
            .map(|id| graph.raw_bytes.get(id).copied().unwrap_or(0))
            .sum();
        if keep_atomic && self.cur_bytes.saturating_add(group_bytes) > self.limit {
            self.flush();
        }
        if keep_atomic && group_bytes <= self.limit {
            self.cur.extend(local);
            self.cur_bytes = self.cur_bytes.saturating_add(group_bytes);
        } else {
            self.push_split(&local, graph);
        }
    }

    fn finish(mut self) -> Vec<Vec<Id>> {
        self.flush();
        self.chunks
    }
}

fn split_grouped_entries_by_raw<G, I>(
    spec: GroupedSpec<'_, G>,
    graph: &GraphView<'_>,
) -> Vec<Vec<Id>>
where
    G: IntoIterator<Item = I>,
    I: IntoIterator<Item = Id>,
{
    if spec.primary.is_empty() {
        return Vec::new();
    }
    let mut acc = ChunkAcc::new(spec.limit);
    let mut placed: BTreeSet<Id> = BTreeSet::new();
    for &id in spec.pinned_first {
        if spec.primary.contains(&id) && placed.insert(id) {
            acc.cur.push(id);
            acc.cur_bytes = acc
                .cur_bytes
                .saturating_add(graph.raw_bytes.get(&id).copied().unwrap_or(0));
        }
    }
    for seeds in spec.seed_groups {
        let mut local: Vec<Id> = graph
            .closure_where(seeds, |id| {
                spec.primary.contains(&id) && !placed.contains(&id)
            })
            .into_iter()
            .collect();
        placed.extend(local.iter().copied());
        local.sort_by_key(|&id| graph.order_key(id));
        acc.push_group(local, true, graph);
    }
    let mut tail: Vec<Id> = spec
        .primary
        .iter()
        .copied()
        .filter(|id| !placed.contains(id))
        .collect();
    tail.sort_by_key(|&id| graph.order_key(id));
    acc.push_group(tail, false, graph);
    acc.finish()
}

fn split_entries_by_raw(ordered: &[Id], graph: &GraphView<'_>, limit: u64) -> Vec<Vec<Id>> {
    let mut acc = ChunkAcc::new(limit);
    acc.push_split(ordered, graph);
    acc.finish()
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

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_core::NeutralKind;
    use gemdota_assets::{
        Appearance, Identity, Material, Model, NamedParticle, ParticleSet, Scale, SourceParticle,
        Texture, TextureParts, Tier,
        appearance::Part,
        material::{Parameter, Value},
        model::{Mesh, Positions, Primitive, VertexBuffer},
        pack::bundle::compress_frame_lz4,
        texture::{Format, Packing},
    };

    fn make_test_bc7_tex(extent: [u32; 2], tag: u8) -> Texture {
        let byte_len = (extent[0] as usize) * (extent[1] as usize);
        Texture::new(TextureParts {
            format: Format::Bc7,
            packing: Packing::Plain,
            srgb: true,
            extent,
            display: extent,
            layers: 1,
            cube: false,
            volume: false,
            levels: vec![vec![tag; byte_len]],
            sequences: Vec::new(),
        })
        .expect("texture")
    }

    fn make_test_model(mat: Link<Material>) -> Model {
        Model {
            source: None,
            bones: Vec::new(),
            attachments: Vec::new(),
            groups: Vec::new(),
            default_mask: 0,
            skins: Vec::new(),
            switch_distances: Vec::new(),
            meshes: vec![Mesh {
                name: "body".into(),
                lod_mask: 1,
                group_mask: 0,
                bindings: Vec::new(),
                buffers: vec![VertexBuffer {
                    positions: Positions::Compact(vec![[0, 0, 0], [1, 0, 0], [0, 1, 0]].into()),
                    normals: vec![[0.0, 0.0, 1.0]; 3].into(),
                    tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3].into(),
                    attributes: Vec::new(),
                    skin: Vec::new().into(),
                    secondary: Vec::new().into(),
                }],
                primitives: vec![Primitive {
                    vertices: 0,
                    material: mat,
                    indices: vec![0_u32, 1, 2].into(),
                    tint: [1.0; 4],
                }],
                hitboxes: Vec::new(),
                face: None,
            }],
            cloth: None,
        }
    }

    fn make_test_appearance(name: &str, model: Link<Model>) -> Appearance {
        Appearance {
            template: TemplateId::named(name),
            hero: None,
            placement: None,
            scale: Scale::ONE,
            base: Part {
                model,
                skin: 0,
                groups: Vec::new(),
                bone_merge: Vec::new(),
            },
            equipment: Vec::new(),
            changes: Vec::new(),
            worn_effects: Vec::new(),
            portrait: None,
            expression: None,
            anim: Default::default(),
        }
    }

    #[test]
    fn active_camp_neutrals_classify_into_units_neutrals_and_map_spawnables() {
        let groups = classify_core_unit_templates();
        let dota_units = map_spawnable_unit_templates(dotaoss_core::DOTA_ID);
        let active_camp_creeps = [
            NeutralKind::Eimermole,
            NeutralKind::EimermoleForeman,
            NeutralKind::OdobenusFootman,
            NeutralKind::OdobenusFrostmage,
            NeutralKind::OgreSeal,
            NeutralKind::OgreSealPup,
            NeutralKind::Radigull,
        ];
        for kind in active_camp_creeps {
            let unit = kind.neutral().unit;
            assert_eq!(
                groups.get(unit).copied(),
                Some(BucketRole::UnitsNeutrals),
                "active camp neutral {unit} must classify into UnitsNeutrals"
            );
            assert!(
                dota_units.contains(unit),
                "active camp neutral {unit} must be in Dota map_spawnable_unit_templates"
            );
        }
        assert_eq!(
            groups.get(NeutralKind::Roshan.neutral().unit).copied(),
            Some(BucketRole::UnitsRoshan),
        );
        for neutral in &dotaoss_core::NEUTRALS {
            let expected = if neutral.kind == NeutralKind::Roshan {
                BucketRole::UnitsRoshan
            } else {
                BucketRole::UnitsNeutrals
            };
            assert_eq!(
                groups.get(neutral.unit).copied(),
                Some(expected),
                "neutral {} must classify as {:?}",
                neutral.unit,
                expected
            );
        }
        let dota_map = dotaoss_core::map_of(dotaoss_core::DOTA_ID);
        for camp in dota_map.camps {
            if !camp.flooded {
                for (_, roster) in dotaoss_core::rosters_of(camp) {
                    for &kind in roster.creeps {
                        assert!(
                            dota_units.contains(kind.neutral().unit),
                            "dry camp neutral {} missing from map_spawnable_unit_templates",
                            kind.neutral().unit
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn multi_chunk_unit_groups_keep_each_template_closure_contiguous() {
        // Construct 6 neutral templates (~8 MiB raw each -> ~48 MiB total) whose textures have
        // arbitrary digests that would scatter across sub-buckets under global `(kind, id)` sort.
        // With `INCREMENTAL_UNIT_RAW_TARGET` = 26 MiB, 3 templates (~24 MiB) fit per sub-bucket,
        // yielding 2 contiguous sub-buckets.
        let id = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
        let mut writer = Writer::new(id, 1 << 20).expect("writer");
        let (boot_desc, match_desc) = (Link::boot_descriptor(), Link::match_descriptor());
        writer
            .insert(boot_desc, &BootDescriptor::default())
            .expect("boot_desc");
        writer
            .insert(match_desc, &MatchDescriptor::default())
            .expect("match_desc");
        let mut roots = PartitionRoots {
            boot_descriptor: Some(boot_desc),
            match_descriptor: Some(match_desc),
            ..PartitionRoots::default()
        };

        let mut template_entries: BTreeMap<String, Vec<Id>> = BTreeMap::new();
        for idx in 0_u8..6 {
            let name = format!("neutral_locality_test_{idx}");
            let ids = add_synthetic_unit(&mut writer, &mut roots, &name, 2, idx % 2 == 1);
            template_entries.insert(name, ids);
        }

        let layout = build_partition_layout(&writer, &roots).expect("partition layout");
        let neutral_count = layout
            .buckets
            .iter()
            .filter(|b| b.role == BucketRole::UnitsNeutrals)
            .count();
        assert_eq!(
            neutral_count, 2,
            "6 x 8 MiB templates -> 2 x 26 MiB buckets"
        );

        let store = writer
            .finish_partitioned(layout, compress_frame_lz4)
            .expect("finish_partitioned");
        let pack =
            Pack::open_manifest(&store.manifest, Some(store.root_b3), Some(id)).expect("pack");
        let audit = audit_partition(&pack, &store, Some(&roots));
        assert_eq!(
            (audit.unreachable_buckets, audit.uncovered_lookup_roots),
            (0, 0)
        );

        for (name, ids) in &template_entries {
            let owners: BTreeSet<BucketId> = ids
                .iter()
                .map(|&entry_id| {
                    pack.entry_bucket(pack.lookup(entry_id).expect("entry present"))
                        .expect("primary bucket")
                })
                .collect();
            assert_eq!(
                owners.len(),
                1,
                "template {name} scattered across {owners:?}"
            );
            let bucket = &pack.buckets()[owners.iter().next().expect("owner").index()];
            assert_eq!(bucket.role, BucketRole::UnitsNeutrals);
            assert!(bucket.deps.is_empty(), "sibling sub-bucket dep on {name}");
        }
    }

    fn test_digest(key: &str, invert: bool) -> [u8; 16] {
        let mut bytes = *blake3::hash(key.as_bytes())
            .as_bytes()
            .first_chunk::<16>()
            .expect("128 bits");
        if invert {
            for b in &mut bytes {
                *b ^= 0xFF;
            }
        }
        bytes
    }

    fn add_synthetic_unit(
        writer: &mut Writer,
        roots: &mut PartitionRoots,
        name: &str,
        tex_count: usize,
        invert: bool,
    ) -> Vec<Id> {
        let mut params = Vec::with_capacity(tex_count);
        let mut entry_ids = Vec::with_capacity(tex_count + 3);
        for t in 0..tex_count {
            let tex_key = format!("units/{name}/tex_{t:02}.vtex_c");
            let tex = Link::<Texture>::from_digest(test_digest(&tex_key, invert));
            writer
                .insert(tex, &make_test_bc7_tex([2048, 2048], t as u8))
                .expect("unit tex");
            roots.entry_keys.insert(tex.id(), tex_key);
            entry_ids.push(tex.id());
            params.push(Parameter {
                name: format!("g_tTex{t}"),
                value: Value::Texture(tex),
            });
        }
        let mat_key = format!("units/{name}/body.vmat_c");
        let mdl_key = format!("units/{name}/body.vmdl_c");
        let app_key = format!("appearance/{name}");
        let mat = Link::<Material>::from_digest(test_digest(&mat_key, invert));
        let mdl = Link::<Model>::from_digest(test_digest(&mdl_key, invert));
        let app = Link::<Appearance>::from_digest(test_digest(&app_key, invert));
        writer
            .insert(
                mat,
                &Material {
                    shader: "hero.vfx".into(),
                    parameters: params,
                    attributes: Vec::new(),
                    render_attributes: Vec::new(),
                },
            )
            .expect("unit mat");
        writer.insert(mdl, &make_test_model(mat)).expect("unit mdl");
        writer
            .insert(app, &make_test_appearance(name, mdl))
            .expect("unit app");
        roots.entry_keys.insert(mat.id(), mat_key);
        roots.entry_keys.insert(mdl.id(), mdl_key);
        roots.entry_keys.insert(app.id(), app_key);
        roots
            .units
            .insert(name.to_owned(), BTreeSet::from([app.id()]));
        roots
            .unit_groups
            .insert(name.to_owned(), BucketRole::UnitsNeutrals);
        entry_ids.extend([mat.id(), mdl.id(), app.id()]);
        entry_ids
    }

    fn add_synthetic_match_core_roots(
        writer: &mut Writer,
        roots: &mut PartitionRoots,
        count: u8,
        invert: bool,
    ) -> Vec<NamedParticle> {
        let mut selection_particles = Vec::new();
        for idx in 0..count {
            let ui_key = format!("panorama/images/hud/panel_{idx:02}.vtex_c");
            let ui_tex = Link::<Texture>::from_digest(test_digest(&ui_key, invert));
            writer
                .insert(ui_tex, &make_test_bc7_tex([4096, 2048], 0x20 + idx))
                .expect("ui tex");
            roots.entry_keys.insert(ui_tex.id(), ui_key.clone());
            roots.insert_match_core(ui_key, ui_tex.id());

            let fx_key = format!("particles/shared/spell_{idx:02}.vpcf_c");
            let fx_src_key = format!("particles/shared/spell_{idx:02}.vpcf_src");
            let fx_tex_key = format!("materials/particle/spell_{idx:02}.vtex_c");
            let fx_tex = Link::<Texture>::from_digest(test_digest(&fx_tex_key, invert));
            let fx_src = Link::<SourceParticle>::from_digest(test_digest(&fx_src_key, invert));
            let fx_set = Link::<ParticleSet>::from_digest(test_digest(&fx_key, invert));
            writer
                .insert(fx_tex, &make_test_bc7_tex([4096, 2048], 0x60 + idx))
                .expect("fx tex");
            writer
                .insert(
                    fx_src,
                    &SourceParticle {
                        bytes: vec![idx; 64].into(),
                    },
                )
                .expect("fx src");
            writer
                .insert(
                    fx_set,
                    &ParticleSet {
                        root: fx_src,
                        systems: vec![fx_src],
                        snapshots: Vec::new(),
                        materials: Vec::new(),
                        models: Vec::new(),
                        textures: vec![fx_tex],
                    },
                )
                .expect("fx set");
            roots.entry_keys.insert(fx_tex.id(), fx_tex_key);
            roots.entry_keys.insert(fx_src.id(), fx_src_key);
            roots.entry_keys.insert(fx_set.id(), fx_key.clone());
            roots.insert_match_core(fx_key.clone(), fx_set.id());
            selection_particles.push(NamedParticle {
                path: fx_key,
                set: fx_set,
            });
        }
        let demo_key = "hero_demo/panorama/images/emoticons/rune.vtex_c".to_owned();
        let demo_tex = Link::<Texture>::from_digest(test_digest(&demo_key, invert));
        writer
            .insert(demo_tex, &make_test_bc7_tex([2048, 2048], 0x99))
            .expect("demo tex");
        roots.entry_keys.insert(demo_tex.id(), demo_key.clone());
        roots.insert_match_core(demo_key, demo_tex.id());
        selection_particles
    }

    fn build_logical_layout_for_digest_scheme(
        invert: bool,
    ) -> Vec<(BucketRole, String, Vec<String>, Vec<String>)> {
        let id = Identity::new([7; 32], [8; 32], [9; 32], Tier::Bc);
        let mut writer = Writer::new(id, 1 << 20).expect("writer");
        let (boot_desc, match_desc) = (Link::boot_descriptor(), Link::match_descriptor());
        writer
            .insert(boot_desc, &BootDescriptor::default())
            .expect("boot_desc");

        let mut roots = PartitionRoots {
            boot_descriptor: Some(boot_desc),
            match_descriptor: Some(match_desc),
            ..PartitionRoots::default()
        };
        roots
            .entry_keys
            .insert(boot_desc.id(), "descriptor/boot".into());
        roots
            .entry_keys
            .insert(match_desc.id(), "descriptor/match".into());

        // Normal multi-chunk neutrals (4 x 8 MiB) plus one oversized neutral (7 x 4 MiB = 28 MiB
        // > `INCREMENTAL_UNIT_RAW_TARGET` = 26 MiB) that must split across two sub-buckets.
        for name in ["neutral_a", "neutral_b", "neutral_c", "neutral_d"] {
            add_synthetic_unit(&mut writer, &mut roots, name, 2, invert);
        }
        add_synthetic_unit(&mut writer, &mut roots, "neutral_giant", 7, invert);
        // Multi-chunk MatchCore UI (5 x 8 MiB = 40 MiB > 36 MiB), Hero Demo, and FX (5 x 8 MiB).
        let selection_particles =
            add_synthetic_match_core_roots(&mut writer, &mut roots, 5, invert);
        writer
            .insert(
                match_desc,
                &MatchDescriptor {
                    selection_particles,
                    ..MatchDescriptor::default()
                },
            )
            .expect("match_desc");

        let layout = build_partition_layout(&writer, &roots).expect("partition layout");
        let label = |entry_id: Id| {
            roots
                .entry_keys
                .get(&entry_id)
                .cloned()
                .expect("every entry has a logical key")
        };
        layout
            .buckets
            .into_iter()
            .map(|b| {
                (
                    b.role,
                    b.name,
                    b.primary.into_iter().map(&label).collect(),
                    b.extra.into_iter().map(&label).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn partition_grouping_is_invariant_to_asset_id_digests() {
        let forward = build_logical_layout_for_digest_scheme(false);
        let inverted = build_logical_layout_for_digest_scheme(true);

        let match_core: Vec<_> = forward
            .iter()
            .filter(|(role, _, _, _)| *role == BucketRole::MatchCore)
            .collect();
        assert!(
            match_core.len() >= 3,
            "expected multi-chunk MatchCore split, got {} buckets",
            match_core.len()
        );
        let mc0 = &match_core[0].2;
        assert!(mc0.iter().any(|k| k == "descriptor/match"));
        assert!(
            mc0.iter()
                .all(|k| !k.starts_with("particles/") && !k.starts_with("hero_demo/")),
            "MatchDescriptor must not swallow FX or Hero Demo roots into match_core_0: {mc0:?}"
        );
        let giant_buckets: BTreeSet<&str> = forward
            .iter()
            .filter(|(role, _, primary, _)| {
                *role == BucketRole::UnitsNeutrals
                    && primary
                        .iter()
                        .any(|k| k.starts_with("units/neutral_giant/"))
            })
            .map(|(_, name, _, _)| name.as_str())
            .collect();
        assert!(
            giant_buckets.len() >= 2,
            "expected oversized neutral template (>26 MiB) to split across >=2 buckets, got {giant_buckets:?}"
        );
        assert_eq!(
            forward, inverted,
            "bucket membership and order must be invariant to BLAKE3 Id digest assignments"
        );
    }
}
