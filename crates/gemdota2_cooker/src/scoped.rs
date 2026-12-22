//! Fast scoped pack cooking for `.drp` replays and general `(map, heroes)` packs.
use super::{
    Catalog, Cooked, Cosmetics, Install, PanoramaClosure, Plan,
    closure::{
        HUD_BUFF_ICON_PATHS, ROOT_BOOT, ROOT_CORE, ROOT_DASHBOARD, ROOT_EXTRAS, ROOT_HERO_PICK,
        ROOT_SETTINGS, ROOT_TOOLTIPS, WORLD_HEALTHBAR_IMAGE_PATHS,
    },
    fields::Fields,
    hud::{MapOverview, cook_keymap, cook_locale_table, cook_shop_catalog},
    install::{compiled, mount_digest},
    partition::{self, HeroPartitionInput, PartitionAudit, PartitionRoots, ScenePartitionInput},
    standing::standing_units,
    world::{read_map_overview, resolve_map_frame, world_entity_keys},
};
use crate::{Error, Result};
use dotaoss_proto::{AbilityId, MapId, ReplayRecord, ServerMsg};
use dotaoss_replay::reader::ReplayPlayer;
use gemdota2_anim::SequenceGraph;
use gemdota2_assets::{
    Appearance, AppearanceBinding, BootDescriptor, Codec, DefaultKeymap, HeroArt, HeroScriptMeta,
    IconArt, Kind, Link, MapAssets, MatchDescriptor, MinimapArt, NamedParticle, NamedPath, Pack,
    ParticleBinding, PlacedUnit, SceneCamera, SceneParticleEmitter, SceneWorldEntry, ShopCatalog,
    SoundBank, SourceSound, Texture, Tier, UnitCombatMeta,
    dota_7029_constants::{ATTACK_ACTIVITY, SECOND_ATTACK_ACTIVITY},
    texture::{Class, Role},
};
use heatel::{
    Budget, Resource,
    keyvalues::{parse_ordered, text},
    kv3::Value,
    panorama::{Panel as PanoramaPanel, read_layout_in},
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

const MAX_REPLAY_BYTES: u64 = 256 << 20;
const MAX_FONT_BYTES: u64 = 16 << 20;
const PRIMARY_FONT_FILE: &str = "radiance-regular.otf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapChoice {
    Dota,
    Demo,
}

impl MapChoice {
    pub fn world_path(self) -> &'static str {
        match self {
            Self::Dota => "maps/dota/world.vwrld_c",
            Self::Demo => "maps/hero_demo_main/world.vwrld_c",
        }
    }

    pub fn from_map_id(id: MapId) -> Self {
        if id.0 == 1 { Self::Demo } else { Self::Dota }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeroSelection {
    All,
    List(Vec<String>),
}

#[derive(Clone, Debug)]
pub struct CookOptions {
    pub dota_dir: PathBuf,
    pub tier: Tier,
    pub codec: Codec,
    pub skip_mips: u8,
    pub map: MapChoice,
    pub heroes: HeroSelection,
    pub extra_templates: BTreeSet<String>,
    pub extra_abilities: BTreeSet<String>,
    pub extra_items: BTreeSet<String>,
    pub include_all_units: bool,
    pub include_world: bool,
    pub include_demo_map: bool,
    pub include_hud: bool,
    pub include_particles: bool,
    pub include_audio: bool,
}

impl CookOptions {
    pub fn for_map(dota_dir: PathBuf, map: MapChoice, heroes: HeroSelection) -> Self {
        Self {
            dota_dir,
            tier: Tier::Bc,
            codec: Codec::Zstd,
            skip_mips: 0,
            map,
            heroes,
            extra_templates: BTreeSet::new(),
            extra_abilities: BTreeSet::new(),
            extra_items: BTreeSet::new(),
            include_all_units: true,
            include_world: true,
            include_demo_map: matches!(map, MapChoice::Dota),
            include_hud: true,
            include_particles: true,
            include_audio: true,
        }
    }
}

/// Facts extracted from a `.drp` replay for fast scoped asset cooking.
#[derive(Clone, Debug)]
pub struct ReplaySummary {
    pub map: MapChoice,
    pub heroes: Vec<String>,
    pub templates: BTreeSet<String>,
    pub abilities: BTreeSet<String>,
    pub items: BTreeSet<String>,
    pub ticks: u32,
}

/// Coverage counts, split descriptors, partition audit, and encoded CAS store from `cook_pack`.
pub struct CookReport {
    pub cooked: Cooked,
    pub boot_descriptor: BootDescriptor,
    pub match_descriptor: MatchDescriptor,
    pub audit: PartitionAudit,
    pub pack_graph: [u8; 32],
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    pub bucket_count: usize,
    pub total_entries: usize,
    pub kind_counts: BTreeMap<Kind, usize>,
    pub hero_count: usize,
    pub unit_count: usize,
    pub hud_layout_count: usize,
    pub font_count: usize,
    pub locale_count: usize,
    pub particle_count: usize,
    pub sound_count: usize,
}

/// Inspect a `.drp` replay to discover its map, picked heroes, unit templates,
/// and abilities without modifying the replay file.
pub fn inspect_replay(path: &Path) -> Result<ReplaySummary> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_REPLAY_BYTES {
        return Err(Error::Limit("replay file size"));
    }
    let bytes = fs::read(path)?;
    let mut player = ReplayPlayer::from_reader(Cursor::new(bytes));

    let mut map = None;
    let mut heroes = BTreeSet::new();
    let mut templates = BTreeSet::new();
    let mut abilities = BTreeSet::new();
    let mut items = BTreeSet::new();
    let mut ticks = 0_u32;

    for _ in 0..65_536 {
        let records = player.read_through(u32::MAX);
        if let Some(err) = player.error() {
            return Err(Error::Replay(err.to_string()));
        }
        for record in records {
            let ReplayRecord::Msg(msg) = record else {
                continue;
            };
            let view = match &msg {
                ServerMsg::MatchStart { info } => {
                    map = Some(MapChoice::from_map_id(info.map));
                    for pick in &info.picks {
                        if let Some(def) = dotaoss_core::hero_def(pick.hero) {
                            heroes.insert(def.key.to_owned());
                            collect_hero_abilities(def.key, &mut abilities);
                        }
                    }
                    None
                }
                ServerMsg::Spectate(rec) => Some(&rec.view),
                ServerMsg::Tick(rec) => Some(&rec.view),
                _ => None,
            };
            if let Some(view) = view {
                ticks = ticks.max(view.tick.index());
                for unit in &view.units {
                    if let Some(key) = unit.template.and_then(|t| t.key()) {
                        templates.insert(key.to_owned());
                    }
                    if let Some(hero) = unit.hero
                        && let Some(def) = dotaoss_core::hero_def(hero)
                    {
                        heroes.insert(def.key.to_owned());
                    }
                    for ab in &unit.abilities {
                        if let Some(def) = dotaoss_core::ability_def(ab.id) {
                            abilities.insert(def.key.to_owned());
                        }
                    }
                    for item in unit.items.iter().flatten().chain(&unit.town_portal) {
                        if let Some(def) = dotaoss_core::item_def(item.id) {
                            items.insert(def.key.to_owned());
                        }
                    }
                    if let Some(neutral) = &unit.neutral
                        && let Some(def) = dotaoss_core::item_def(neutral.artifact)
                    {
                        items.insert(def.key.to_owned());
                    }
                }
                for player in &view.players {
                    if let Some(stash) = &player.stash {
                        for item in stash.iter().flatten() {
                            if let Some(def) = dotaoss_core::item_def(item.id) {
                                items.insert(def.key.to_owned());
                            }
                        }
                    }
                }
            }
        }
        if player.finished() {
            break;
        }
    }

    let map = map.ok_or(Error::Invalid("replay missing MatchStart"))?;
    Ok(ReplaySummary {
        map,
        heroes: heroes.into_iter().collect(),
        templates,
        abilities,
        items,
        ticks,
    })
}

/// Build scoped cook options directly from an inspected replay.
pub fn options_from_replay(dota_dir: PathBuf, summary: &ReplaySummary) -> CookOptions {
    CookOptions {
        dota_dir,
        tier: Tier::Bc,
        codec: Codec::Zstd,
        skip_mips: 0,
        map: summary.map,
        heroes: HeroSelection::List(summary.heroes.clone()),
        extra_templates: summary.templates.clone(),
        extra_abilities: summary.abilities.clone(),
        extra_items: summary.items.clone(),
        include_all_units: false,
        include_world: true,
        include_demo_map: false,
        include_hud: true,
        include_particles: true,
        include_audio: true,
    }
}

const DEMO_LOOSE_FILES: &[&str] = &[
    "resource/overviews/hero_demo_main.txt",
    "materials/overviews/hero_demo_main.vmat_c",
    "resource/addon_english.txt",
    "panorama/layout/custom_game/hud_hero_demo.vxml_c",
    "panorama/styles/hud_hero_demo.vcss_c",
    "panorama/images/refresh_icon_png.vtex_c",
    "panorama/images/control_icons/single_arrow_left_png.vtex_c",
    "panorama/images/settings/settings_rock_texture_png.vtex_c",
    "panorama/images/heroes/npc_dota_neutral_kobold_taskmaster_png.vtex_c",
    "panorama/images/hud/facets/icons/healing_png.vtex_c",
    "panorama/images/hud/facets/icons/xp_png.vtex_c",
    "panorama/scripts/hud_hero_demo.vjs_c",
    "scripts/vscripts/addon_game_mode.lua",
    "scripts/vscripts/events.lua",
    "scripts/vscripts/lm_take_no_damage.lua",
];

fn push_demo_digest_files(demo_root: &Path, digest_files: &mut Vec<(String, PathBuf)>) {
    for rel in DEMO_LOOSE_FILES {
        let candidate = demo_root.join(rel);
        if candidate.is_file() {
            digest_files.push((format!("hero_demo/{rel}"), candidate));
        }
    }
}

fn cook_map(
    install: &Install,
    game_root: &Path,
    choice: MapChoice,
    include_minimap: bool,
    catalog: &mut Catalog,
    plan: &mut Plan,
    digest_files: &mut Vec<(String, PathBuf)>,
) -> Result<Option<MapAssets>> {
    let world_path = choice.world_path();
    if !install.contains(world_path) {
        return Ok(None);
    }
    let loose_overview = match choice {
        MapChoice::Dota => None,
        MapChoice::Demo => {
            let path =
                game_root.join("dota_addons/hero_demo/resource/overviews/hero_demo_main.txt");
            fs::read(&path).ok()
        }
    };
    if let Some(bytes) = loose_overview.clone() {
        plan.set_overview(world_path, bytes);
    }
    let overview = read_map_overview(install, world_path, loose_overview.as_deref());
    let world = plan.world(world_path)?;
    let mut water_flow = None;
    let mut map_frame = None;
    if let Ok(env) = install.world_environment(world_path) {
        if let Some(flow) = env
            .zones
            .iter()
            .find_map(|zone| zone.water_flow_map.as_deref())
            && install.contains_resource(flow)
        {
            water_flow = Some(plan.texture(flow, Class::World, Role::Data)?);
        }
        let world_desc = install.world(world_path).ok();
        map_frame =
            resolve_map_frame(&env, world_desc.as_ref(), overview.as_ref()).map(|(frame, _)| frame);
    }
    let minimap = if include_minimap {
        schedule_minimap(install, overview.as_ref(), plan, digest_files)?
    } else {
        None
    };
    let map_id = match choice {
        MapChoice::Dota => dotaoss_core::DOTA_ID,
        MapChoice::Demo => dotaoss_core::DEMO_ID,
    };
    let mut placed_units = Vec::new();
    if let Some(frame) = map_frame {
        let lumps = install.entities_with_keys(world_path, &world_entity_keys())?;
        let simulated = partition::map_spawnable_unit_templates(map_id);
        for unit in standing_units(&lumps, &simulated, frame.sim_offset) {
            if unit.model.is_some() {
                placed_units.push(unit.placed.clone());
            }
            catalog.stand(&unit.placed.name, unit.model);
        }
    }
    Ok(Some(MapAssets {
        map_id: map_id.0,
        world,
        water_flow,
        map_frame,
        minimap,
        placed_units,
    }))
}

/// Cook a verified native/web asset pack and descriptor according to `options`.
pub fn cook_pack(options: &CookOptions) -> Result<CookReport> {
    let dota_dir = &options.dota_dir;
    let game_root = dota_dir.parent().ok_or(Error::Invalid("dota dir parent"))?;
    let core_dir = game_root.join("core");
    let mut install = Install::open(dota_dir)?;
    let has_core = core_dir.join("pak01_dir.vpk").is_file();
    if has_core {
        install = install.with_core(&core_dir)?;
    }
    let mut loose_digest_files: Vec<(String, PathBuf)> = Vec::new();
    let map_vpk_path = match options.map {
        MapChoice::Dota => {
            install = install.overlay("maps/dota.vpk")?;
            dota_dir.join("maps/dota.vpk")
        }
        MapChoice::Demo => {
            let demo_root = game_root.join("dota_addons/hero_demo");
            install = install
                .overlay_at(&demo_root, "maps/hero_demo_main.vpk")?
                .overlay_dir(&demo_root)?;
            push_demo_digest_files(&demo_root, &mut loose_digest_files);
            demo_root.join("maps/hero_demo_main.vpk")
        }
    };

    let mut catalog = Catalog::read(&install)?;
    let cosmetics = Cosmetics::read(&install)?;
    let mut plan = Plan::new(options.tier, options.skip_mips);

    let mut digest_files: Vec<(String, PathBuf)> = vec![
        ("dota/pak01_dir.vpk".into(), dota_dir.join("pak01_dir.vpk")),
        ("map.vpk".into(), map_vpk_path),
    ];
    let steam_inf = dota_dir.join("steam.inf");
    if steam_inf.is_file() {
        digest_files.push(("dota/steam.inf".into(), steam_inf));
    }
    if has_core {
        digest_files.push(("core/pak01_dir.vpk".into(), core_dir.join("pak01_dir.vpk")));
    }
    digest_files.extend(loose_digest_files);

    // 1. Map / World + water flow map + cooked MapFrame & overview metadata.
    let mut roots = PartitionRoots {
        unit_groups: partition::classify_core_unit_templates(),
        ..PartitionRoots::default()
    };
    let primary_map_id = match options.map {
        MapChoice::Dota => dotaoss_core::DOTA_ID.0,
        MapChoice::Demo => dotaoss_core::DEMO_ID.0,
    };
    let mut maps: Vec<MapAssets> = Vec::new();
    let record_map_roots = |roots: &mut PartitionRoots, choice: MapChoice, m: &MapAssets| {
        let target = match choice {
            MapChoice::Dota => &mut roots.map_dota,
            MapChoice::Demo => &mut roots.map_demo,
        };
        target.insert(m.world.id());
        if let Some(flow) = m.water_flow {
            target.insert(flow.id());
        }
        if let Some(mini) = m.minimap {
            target.insert(mini.id());
        }
        roots.map_unit_templates.insert(
            m.map_id,
            partition::map_spawnable_unit_templates(MapId(m.map_id)),
        );
    };
    if options.include_world {
        if let Some(primary) = cook_map(
            &install,
            game_root,
            options.map,
            options.include_hud,
            &mut catalog,
            &mut plan,
            &mut digest_files,
        )? {
            record_map_roots(&mut roots, options.map, &primary);
            maps.push(primary);
        }
        // Embed secondary Hero Demo map assets inside `dota` packs so Main Menu -> Demo Hero
        // switches cleanly to authentic `hero_demo_main` terrain, HeightField, and minimap.
        // Mount both the addon VPK and loose directory as fallbacks AFTER `pak01` so addon
        // files never shadow base `dota` assets.
        if options.map == MapChoice::Dota && options.include_demo_map {
            let demo_root = game_root.join("dota_addons/hero_demo");
            let demo_vpk = demo_root.join("maps/hero_demo_main.vpk");
            install.push_fallback_overlay_at(&demo_root, "maps/hero_demo_main.vpk")?;
            install.push_fallback_dir(&demo_root)?;
            digest_files.push(("hero_demo/maps/hero_demo_main.vpk".into(), demo_vpk));
            push_demo_digest_files(&demo_root, &mut digest_files);
            if let Some(demo) = cook_map(
                &install,
                game_root,
                MapChoice::Demo,
                options.include_hud,
                &mut catalog,
                &mut plan,
                &mut digest_files,
            )? {
                record_map_roots(&mut roots, MapChoice::Demo, &demo);
                maps.push(demo);
            }
        }
    }

    // 2. Participating heroes (assembled with default cosmetics).
    let selected_heroes = resolve_heroes(&catalog, &options.heroes)?;
    let ability_ids: BTreeMap<&'static str, AbilityId> = dotaoss_core::ABILITIES
        .iter()
        .filter(|def| !def.retired && !def.key.is_empty())
        .map(|def| (def.key, def.id))
        .collect();
    let mut cooked_appearances = BTreeSet::new();
    let mut appearance_links: BTreeMap<String, Link<Appearance>> = BTreeMap::new();
    let mut hero_count = 0usize;
    let mut abilities = options.extra_abilities.clone();
    let mut hero_abilities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut hero_base_models: BTreeMap<String, String> = BTreeMap::new();
    let mut hero_name_to_id: BTreeMap<String, u16> = BTreeMap::new();
    let mut hero_model_dir_to_id: BTreeMap<String, u16> = BTreeMap::new();
    let mut fallback_hero_id = 60_000_u16;
    for hero_name in &selected_heroes {
        let Some(template) = catalog.named(hero_name) else {
            continue;
        };
        let Some(model_path) = template.model.as_deref() else {
            continue;
        };
        if !cooked_appearances.insert(template.name.clone()) {
            continue;
        }
        let appearance = cosmetics.assemble(&install, template, &[], &mut plan)?;
        let link = plan.appearance(appearance)?;
        appearance_links.insert(template.name.clone(), link);
        hero_base_models.insert(template.name.clone(), model_path.to_owned());
        hero_count += 1;

        let hero_id = dotaoss_core::hero_by_key(&template.name)
            .map(|id| id.0)
            .unwrap_or_else(|| {
                let id = fallback_hero_id;
                fallback_hero_id = fallback_hero_id.saturating_add(1);
                id
            });
        let slug = template
            .name
            .split_once("_hero_")
            .map(|(_, s)| s)
            .unwrap_or(&template.name)
            .to_ascii_lowercase();
        hero_name_to_id.insert(template.name.clone(), hero_id);
        if let Some(dir) = hero_model_subdir(model_path) {
            hero_model_dir_to_id.entry(dir).or_insert(hero_id);
        }
        let entry = roots
            .heroes
            .entry(hero_id)
            .or_insert_with(|| HeroPartitionInput {
                hero_id,
                slug,
                template_name: template.name.clone(),
                summon_templates: BTreeSet::new(),
                roots: BTreeSet::new(),
            });
        entry.roots.insert(link.id());

        let per_hero = hero_abilities.entry(hero_name.clone()).or_default();
        collect_hero_abilities(hero_name, per_hero);
        abilities.extend(per_hero.iter().cloned());
    }
    if matches!(options.heroes, HeroSelection::All) {
        for &ab_key in ability_ids.keys() {
            abilities.insert(ab_key.to_owned());
        }
    }

    // 3. Non-hero unit templates (creeps, towers, barracks, ancient, couriers, neutrals, summons).
    let mut unit_count = 0usize;
    for template in catalog.iter().filter(|t| t.hero.is_none()) {
        let wanted = options.include_all_units || options.extra_templates.contains(&template.name);
        if !wanted {
            continue;
        }
        let Some(model_path) = template.model.as_deref() else {
            continue;
        };
        if !install.contains_resource(model_path)
            || !cooked_appearances.insert(template.name.clone())
        {
            continue;
        }
        if let Ok(appearance) = cosmetics.assemble(&install, template, &[], &mut plan) {
            let link = plan.appearance(appearance)?;
            appearance_links.insert(template.name.clone(), link);
            roots
                .units
                .entry(template.name.clone())
                .or_default()
                .insert(link.id());
            // Data-driven summon attribution: non-core unit whose model lives under a hero's
            // own `models/heroes/<dir>/` directory belongs to that hero's bucket.
            if !roots.unit_groups.contains_key(&template.name)
                && let Some(dir) = hero_model_subdir(model_path)
                && let Some(&owner_id) = hero_model_dir_to_id.get(&dir)
                && let Some(hero_entry) = roots.heroes.get_mut(&owner_id)
            {
                hero_entry.summon_templates.insert(template.name.clone());
            }
            unit_count += 1;
        }
    }
    for map in &mut maps {
        let drawn = |unit: &PlacedUnit| cooked_appearances.contains(&unit.name);
        map.placed_units.retain(drawn);
        let names = map.placed_units.iter().map(|unit| unit.name.clone());
        let world_path = MapChoice::from_map_id(MapId(map.map_id)).world_path();
        plan.leave_out(world_path, names.collect());
    }
    let default_portrait = cosmetics.default_portrait(&mut plan)?;
    if let Some(bg) = default_portrait
        .as_ref()
        .and_then(|p| p.background.as_ref())
    {
        roots.match_core.insert(bg.material.id());
    }
    let appearances: Vec<AppearanceBinding> = appearance_links
        .into_iter()
        .map(|(name, appearance)| AppearanceBinding { name, appearance })
        .collect();

    // 3b. Parse `npc_abilities.txt` and each selected hero script once for presentation-only
    //     metadata: ability icon overrides (`AbilityTextureName`), innate flags, particle hints,
    //     and audio scripts. Gameplay values live exclusively in `dotaoss_core`.
    let mut ability_texture_names: BTreeMap<String, String> = BTreeMap::new();
    let mut innate_ability_keys: BTreeSet<String> = BTreeSet::new();
    let mut ability_particle_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut hero_particle_dirs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut hero_precached_particles: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut cook_hero_scripts = Vec::new();
    let npc_abilities_bytes = install.read("scripts/npc/npc_abilities.txt").ok();
    if let Some(bytes) = &npc_abilities_bytes
        && let Ok(raw) = text(bytes)
        && let Ok(tree) = parse_ordered(raw)
        && let Some(ab_root) = tree.get("DOTAAbilities")
    {
        scan_ability_kv_block(
            ab_root,
            &mut ability_texture_names,
            &mut innate_ability_keys,
            &mut ability_particle_map,
            None,
        )?;
    }
    for hero_name in &selected_heroes {
        let script_path = format!("scripts/npc/heroes/{hero_name}.txt");
        if !install.contains(&script_path) {
            continue;
        }
        let bytes = install.read(&script_path)?;
        if let Ok(raw) = text(&bytes)
            && let Ok(tree) = parse_ordered(raw)
            && let Some(block) = tree.get("DOTAHeroes").and_then(|v| v.get(hero_name))
        {
            let dirs = hero_particle_dirs.entry(hero_name.clone()).or_default();
            let prec = hero_precached_particles
                .entry(hero_name.clone())
                .or_default();
            if options.include_particles {
                if let Some(pfile) = block.nonempty("ParticleFile").filter(|s| *s != "0") {
                    let norm = normalize_asset_path(pfile);
                    if let Some(prefix) = norm.strip_suffix(".pcf") {
                        dirs.insert(format!("{prefix}/"));
                    } else {
                        prec.insert(norm);
                    }
                }
                if let Some(folders) = block.nonempty("particle_folder").filter(|s| *s != "0") {
                    insert_particle_folders(folders, dirs);
                }
                if let Some(proj) = block.nonempty("ProjectileModel").filter(|s| *s != "0") {
                    let norm = normalize_asset_path(proj);
                    if let Some(dir) = hero_particle_dir_of(&norm) {
                        dirs.insert(dir);
                    }
                    prec.insert(norm);
                }
                collect_precache_particles(
                    block,
                    Some(dirs),
                    |norm| {
                        prec.insert(norm);
                    },
                    "hero KV depth limit",
                )?;
            }
            if let Some(ab_defs) = block.get("AbilityDefinitions") {
                for (ab_name, _) in ab_defs.children() {
                    if ability_ids.contains_key(ab_name.as_str()) {
                        hero_abilities
                            .entry(hero_name.clone())
                            .or_default()
                            .insert(ab_name.clone());
                        abilities.insert(ab_name.clone());
                    }
                }
                scan_ability_kv_block(
                    ab_defs,
                    &mut ability_texture_names,
                    &mut innate_ability_keys,
                    &mut ability_particle_map,
                    options.include_particles.then_some(dirs),
                )?;
            }
        }
        if options.include_audio {
            cook_hero_scripts.push(NamedPath {
                name: hero_name.clone(),
                path: script_path,
            });
        }
    }

    // 4. Stock Panorama HUD layouts, stylesheets, fonts, localization, HUD art, ShopCatalog,
    //    and DefaultKeymap.
    let mut hud_layouts = Vec::new();
    let mut hud_layout_manifest = Vec::new();
    let mut fonts = Vec::new();
    let mut locales = Vec::new();
    let mut hero_art: Vec<HeroArt> = Vec::new();
    let mut minimap: Option<Link<Texture>> = None;
    let mut minimap_art = MinimapArt::default();
    let mut ability_icons: Vec<IconArt> = Vec::new();
    let mut item_icons: Vec<IconArt> = Vec::new();
    let mut shop_catalog = ShopCatalog::default();
    let mut default_keymap = DefaultKeymap::default();
    let mut scene_worlds: Vec<SceneWorldEntry> = Vec::new();
    let mut ui_particles: Vec<NamedParticle> = Vec::new();

    if install.contains("cfg/dotakeys.lst") {
        let key_bytes = install.read("cfg/dotakeys.lst")?;
        default_keymap = cook_keymap(&key_bytes)?;
    }

    if options.include_hud {
        let demo_root = game_root.join("dota_addons/hero_demo");
        let demo_dir_mounted = options.map == MapChoice::Demo
            || (options.include_world
                && options.map == MapChoice::Dota
                && options.include_demo_map);
        if !demo_dir_mounted && demo_root.is_dir() {
            install.push_fallback_dir(&demo_root)?;
            push_demo_digest_files(&demo_root, &mut digest_files);
        }
        let closure = PanoramaClosure::walk(&install)?;
        let (boot_pano_ids, image_ids_by_path) = closure.schedule_with_ids(&mut plan)?;
        roots.boot.extend(boot_pano_ids);

        let hud_icon_paths: BTreeSet<&str> = WORLD_HEALTHBAR_IMAGE_PATHS
            .iter()
            .map(|&(p, _)| p)
            .chain(HUD_BUFF_ICON_PATHS.iter().copied())
            .collect();
        for (img_path, ids) in &image_ids_by_path {
            let mask = closure.image_roots.get(img_path).copied().unwrap_or(0);
            // Classify strictly by Panorama graph reachability: only images reached
            // exclusively via inactive seasonal/event subtrees (`mask == ROOT_EXTRAS`) go to
            // `ui_extras`; unmasked/active HUD assets stay in blocking `match_core`.
            let target = if (mask & ROOT_BOOT) != 0 {
                &mut roots.boot
            } else if hud_icon_paths.contains(img_path.as_str()) {
                &mut roots.hud_icons
            } else if (mask & (ROOT_DASHBOARD | ROOT_CORE | ROOT_HERO_PICK)) != 0 {
                &mut roots.menu
            } else if mask == ROOT_SETTINGS {
                &mut roots.settings
            } else if (mask & (ROOT_SETTINGS | ROOT_TOOLTIPS)) != 0 {
                // Images shared between Settings/Hero-Showcase tooltips and HUD live in
                // `hud_icons` (present in `Settings`, `Selection`, Hero Showcase, and `MatchCore`)
                // so Menu NEVER drags `match_core` into blocking loads!
                &mut roots.hud_icons
            } else if mask == ROOT_EXTRAS {
                &mut roots.ui_extras
            } else {
                &mut roots.match_core
            };
            target.extend(ids.iter().copied());
        }

        let (discovered_maps, discovered_particles) =
            discover_panorama_scene_refs(&install, &closure.layouts, &closure.layout_roots);
        let mut overlaid_scene_vpks = 0usize;
        for (map_name, dashboard_reachable) in discovered_maps {
            if overlaid_scene_vpks >= 32 {
                break;
            }
            let rel_vpk = format!("maps/{map_name}.vpk");
            let vpk_file = dota_dir.join(&rel_vpk);
            if !vpk_file.is_file() {
                continue;
            }
            if install.push_fallback_overlay(&rel_vpk).is_err() {
                continue;
            }
            overlaid_scene_vpks += 1;
            digest_files.push((rel_vpk, vpk_file));
            let world_path = format!("maps/{map_name}/world.vwrld_c");
            if !install.contains(&world_path) {
                continue;
            }
            let Ok(world_link) = plan.world(&world_path) else {
                continue;
            };
            let (cameras, particles) =
                extract_scene_world_entities(&install, &world_path, &mut plan);
            let mut scene_roots = BTreeSet::new();
            scene_roots.insert(world_link.id());
            for em in &particles {
                scene_roots.insert(em.set.id());
            }
            roots.scenes.insert(
                map_name.clone(),
                ScenePartitionInput {
                    name: map_name.clone(),
                    dashboard_reachable,
                    roots: scene_roots,
                },
            );
            scene_worlds.push(SceneWorldEntry {
                name: map_name,
                world: world_link,
                cameras,
                particles,
            });
        }
        for (particle_path, dashboard_reachable) in discovered_particles {
            if install.contains_resource(&particle_path)
                && let Ok(set) = plan.particle(&particle_path, Class::Hero)
            {
                roots
                    .ui_particles
                    .insert(particle_path.clone(), (dashboard_reachable, set.id()));
                ui_particles.push(NamedParticle {
                    path: particle_path,
                    set,
                });
            }
        }
        hud_layouts = closure.layouts;
        hud_layout_manifest = closure.manifest;

        // Cook ALL loose fonts in dota/panorama/fonts (*.otf / *.ttf, ~1.8 MiB total,
        // including RadianceM for monospaceNumbersFont), placing radiance-regular.otf first.
        let fonts_dir = dota_dir.join("panorama/fonts");
        if fonts_dir.is_dir() {
            let mut font_files: Vec<(String, PathBuf)> = Vec::new();
            for entry in fs::read_dir(&fonts_dir)? {
                let entry = entry?;
                let file_path = entry.path();
                if !file_path.is_file() {
                    continue;
                }
                let Some(ext) = file_path.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                if !ext.eq_ignore_ascii_case("otf") && !ext.eq_ignore_ascii_case("ttf") {
                    continue;
                }
                if let Some(name) = file_path.file_name().and_then(|n| n.to_str()) {
                    font_files.push((name.to_owned(), file_path));
                }
            }
            font_files.sort_by(|(a, _), (b, _)| {
                let a_primary = a.eq_ignore_ascii_case(PRIMARY_FONT_FILE);
                let b_primary = b.eq_ignore_ascii_case(PRIMARY_FONT_FILE);
                b_primary.cmp(&a_primary).then_with(|| a.cmp(b))
            });
            for (name, file_path) in font_files {
                let meta = fs::metadata(&file_path)?;
                if meta.len() > MAX_FONT_BYTES {
                    return Err(Error::Limit("font file size"));
                }
                let logical = format!("panorama/fonts/{name}");
                let bytes = fs::read(&file_path)?;
                let link = plan.panorama_bytes(&logical, bytes)?;
                roots.boot.insert(link.id());
                fonts.push(logical.clone());
                digest_files.push((logical, file_path));
            }
        }
        // Fallback fonts from core VPK if present (includes Courier New for monospaceFont).
        if let Some(shared) = install.shared() {
            let mut fallback: Vec<String> = shared
                .entries()
                .filter(|e| e.ext() == "ttf" && e.dir() == "vgui/fonts")
                .map(|e| e.path())
                .collect();
            fallback.sort();
            for path in fallback {
                if install.contains(&path) {
                    let link = plan.panorama_file(&path)?;
                    roots.fonts_fallback.insert(link.id());
                    fonts.push(path);
                }
            }
        }

        // English localization tables (dota VPK + core panorama_english.txt).
        // English localization tables merged at cook time into one compact sorted binary
        // `GD2LOC\0\x01` table (replaces 14 raw KV1 `.txt` files for <1 ms boot mount).
        let mut loc_paths: Vec<String> = install
            .entries()
            .filter(|e| e.dir() == "resource/localization" && e.name().ends_with("_english"))
            .map(|e| e.path())
            .collect();
        loc_paths.sort();
        let mut raw_locale_tables: Vec<Vec<u8>> = Vec::with_capacity(loc_paths.len() + 1);
        for path in &loc_paths {
            raw_locale_tables.push(install.read(path)?);
        }
        let core_pano_loc = core_dir.join("panorama/localization/panorama_english.txt");
        if core_pano_loc.is_file() {
            let logical = "panorama/localization/panorama_english.txt".to_owned();
            raw_locale_tables.push(fs::read(&core_pano_loc)?);
            digest_files.push((logical, core_pano_loc));
        }
        let demo_addon_loc = game_root.join("dota_addons/hero_demo/resource/addon_english.txt");
        if demo_addon_loc.is_file() {
            raw_locale_tables.push(fs::read(&demo_addon_loc)?);
        }
        if !raw_locale_tables.is_empty() {
            let (cooked_loc, _) = cook_locale_table(raw_locale_tables.iter().map(Vec::as_slice))?;
            let logical = "resource/localization/cooked_english.gd2loc".to_owned();
            let link = plan.panorama_bytes(&logical, cooked_loc)?;
            roots.boot.insert(link.id());
            locales.push(logical);
        }

        // Cooked ShopCatalog from `scripts/shops.txt` + `scripts/npc/items.txt` + `neutral_items.txt`.
        if install.contains("scripts/shops.txt") && install.contains("scripts/npc/items.txt") {
            let shops_bytes = install.read("scripts/shops.txt")?;
            let items_bytes = install.read("scripts/npc/items.txt")?;
            let neutral_bytes = install
                .read("scripts/npc/neutral_items.txt")
                .unwrap_or_default();
            shop_catalog = cook_shop_catalog(&shops_bytes, &items_bytes, &neutral_bytes)?;
        }

        // Primary minimap overview texture resolved during `cook_map` above,
        // plus stock minimap icon sprites (`materials/vgui/hud/minimap_*`).
        minimap = maps
            .iter()
            .find(|m| m.map_id == primary_map_id)
            .and_then(|m| m.minimap);
        minimap_art = schedule_minimap_art(&install, &mut plan)?;
        for tex in [
            minimap_art.tower,
            minimap_art.barracks,
            minimap_art.ancient,
            minimap_art.building,
            minimap_art.ward_obs,
            minimap_art.ward_sentry,
            minimap_art.courier,
            minimap_art.rune,
            minimap_art.ping,
        ]
        .into_iter()
        .flatten()
        {
            roots.hud_icons.insert(tex.id());
        }

        // Portraits (topbar, vertical HUD selection, minimap icons), spell icons & item icons
        // indexed directly into descriptors (zero runtime path synthesis). Vertical selection
        // portraits live in `menu` so the Heroes grid renders immediately; HUD topbar portraits
        // and minimap hero icons live in `hud_icons` (prefetched after Dashboard mounts).
        let mut hero_art_map: BTreeMap<u16, HeroArt> = BTreeMap::new();
        let mut loadout_pedestal_roots: BTreeSet<gemdota2_assets::Id> = BTreeSet::new();
        for hero_def in &dotaoss_core::HEROES {
            let hero_name = hero_def.key;
            let hero_id = hero_def.id;
            let mut schedule_into = |path: String,
                                     bucket: &mut BTreeSet<gemdota2_assets::Id>|
             -> Result<Option<Link<Texture>>> {
                if install.contains(&path) {
                    let link = plan.texture(&path, Class::Interface, Role::Colour)?;
                    bucket.insert(link.id());
                    Ok(Some(link))
                } else {
                    Ok(None)
                }
            };
            let portrait = schedule_into(
                format!("panorama/images/heroes/{hero_name}_png.vtex_c"),
                &mut roots.hud_icons,
            )?;
            let selection_portrait = schedule_into(
                format!("panorama/images/heroes/selection/{hero_name}_png.vtex_c"),
                &mut roots.menu,
            )?;
            let minimap_icon = schedule_into(
                format!("panorama/images/heroes/icons/{hero_name}_png.vtex_c"),
                &mut roots.hud_icons,
            )?;
            let loadout = if selected_heroes.iter().any(|s| s == hero_name) {
                let hero_scale = catalog
                    .named(hero_name)
                    .map_or(gemdota2_assets::Scale::ONE, |u| u.loadout_scale);
                Some(cosmetics.loadout_portrait_for(hero_name, hero_scale, &install, &mut plan)?)
            } else {
                None
            };
            if let Some(bg_model) = loadout.as_ref().and_then(|l| l.background_model) {
                loadout_pedestal_roots.insert(bg_model.id());
            }
            if portrait.is_some()
                || selection_portrait.is_some()
                || minimap_icon.is_some()
                || loadout.is_some()
            {
                hero_art_map.insert(
                    hero_id.0,
                    HeroArt {
                        hero_id: hero_id.0,
                        portrait,
                        selection_portrait,
                        minimap_icon,
                        loadout,
                    },
                );
            }
        }
        if !loadout_pedestal_roots.is_empty() {
            let bucket_name = gemdota2_assets::HERO_LOADOUT_SCENE_BUCKET.to_owned();
            roots.scenes.insert(
                bucket_name.clone(),
                ScenePartitionInput {
                    name: bucket_name,
                    dashboard_reachable: false,
                    roots: loadout_pedestal_roots,
                },
            );
        }
        hero_art = hero_art_map.into_values().collect();

        let mut ability_art_map: BTreeMap<u16, Link<Texture>> = BTreeMap::new();
        for ab_key in &abilities {
            let Some(&id) = ability_ids.get(ab_key.as_str()) else {
                continue;
            };
            let is_innate = innate_ability_keys.contains(ab_key)
                || dotaoss_core::ability_def(id).is_some_and(|d| d.innate);
            if let Some(icon) = resolve_ability_icon_path(
                &install,
                ab_key,
                ability_texture_names.get(ab_key).map(String::as_str),
                is_innate,
            ) {
                let link = plan.texture(&icon, Class::Interface, Role::Colour)?;
                roots.hud_icons.insert(link.id());
                ability_art_map.insert(id.0, link);
            }
        }
        ability_icons = ability_art_map
            .into_iter()
            .map(|(id, texture)| IconArt { id, texture })
            .collect();

        let mut item_keys = options.extra_items.clone();
        for id in [dotaoss_core::SCEPTER_ITEM, dotaoss_core::SHARD_ITEM] {
            if let Some(def) = dotaoss_core::item_def(id) {
                item_keys.insert(def.key.to_owned());
            }
        }
        for category in &shop_catalog.categories {
            for item in &category.items {
                item_keys.insert(item.key.clone());
            }
        }
        // Always include all Dota 7.42a neutral crafting artifacts & enchantments so the
        // Shop Neutrals tab and neutral crafting HUD bind real cooked Dota 7029 icons.
        for tier in dotaoss_core::NEUTRAL_CRAFTING.tiers {
            for pool in tier.artifact_pools {
                for art in pool.artifacts {
                    if let Some(def) = dotaoss_core::item_def(art.item) {
                        item_keys.insert(def.key.to_owned());
                    }
                }
            }
            for ench in tier
                .enchantments
                .global
                .iter()
                .chain(tier.enchantments.strength)
                .chain(tier.enchantments.agility)
                .chain(tier.enchantments.intelligence)
                .chain(tier.enchantments.universal)
            {
                if let Some(def) = dotaoss_core::item_def(ench.item) {
                    item_keys.insert(def.key.to_owned());
                }
            }
        }
        if matches!(options.heroes, HeroSelection::All) || options.extra_items.is_empty() {
            for def in &dotaoss_core::ITEMS {
                item_keys.insert(def.key.to_owned());
            }
        } else {
            let initial: Vec<String> = item_keys.iter().cloned().collect();
            for key in initial {
                if let Some(id) = dotaoss_core::item_by_key(&key)
                    && let Some(def) = dotaoss_core::item_def(id)
                {
                    for recipe in def.recipes() {
                        for &part in recipe.parts {
                            if let Some(part_def) = dotaoss_core::item_def(part) {
                                item_keys.insert(part_def.key.to_owned());
                            }
                        }
                    }
                }
            }
        }
        let mut item_art_map: BTreeMap<u16, Link<Texture>> = BTreeMap::new();
        for item_key in &item_keys {
            if let Some(icon_path) = resolve_item_icon_path(&install, item_key) {
                let link = plan.texture(&icon_path, Class::Interface, Role::Colour)?;
                roots.hud_icons.insert(link.id());
                if let Some(id) = dotaoss_core::item_by_key(item_key) {
                    item_art_map.insert(id.0, link);
                }
            }
        }
        item_icons = item_art_map
            .into_iter()
            .map(|(id, texture)| IconArt { id, texture })
            .collect();
    }

    // 5. Particles & 6. Audio for participating heroes & abilities.
    let mut ability_particles = Vec::new();
    let mut sound_bank = None;
    let mut sound_count = 0usize;
    let mut particle_count = 0usize;

    let mut hero_meta: Vec<HeroScriptMeta> = if options.include_hud {
        catalog
            .iter()
            .filter_map(|unit| unit.hero_meta.clone())
            .collect()
    } else {
        Vec::new()
    };
    hero_meta.sort_by(|a, b| a.key.cmp(&b.key));
    hero_meta.dedup_by(|a, b| a.key == b.key);

    let mut selection_particles: Vec<NamedParticle> = Vec::new();
    if options.include_particles {
        let ability_owners = cook_ability_particles(
            &install,
            ParticleCookInput {
                selected_heroes: &selected_heroes,
                hero_base_models: &hero_base_models,
                hero_particle_dirs: &mut hero_particle_dirs,
                hero_precached_particles: &hero_precached_particles,
                hero_abilities: &hero_abilities,
                abilities: &abilities,
                ability_particle_map: &ability_particle_map,
            },
            &mut plan,
            &mut ability_particles,
            &mut particle_count,
        )?;
        for binding in &ability_particles {
            if let Some(owner_name) = ability_owners.get(&binding.ability)
                && let Some(&hero_id) = hero_name_to_id.get(owner_name)
                && let Some(hero_entry) = roots.heroes.get_mut(&hero_id)
            {
                hero_entry.roots.insert(binding.set.id());
            } else {
                roots.match_core.insert(binding.set.id());
            }
        }
        for raw_path in gemdota2_assets::dota_7029_constants::SELECTION_PARTICLE_PATHS {
            let norm = normalize_asset_path(raw_path);
            if install.contains_resource(&norm) {
                let set = plan.particle(&norm, Class::Hero)?;
                roots.match_core.insert(set.id());
                selection_particles.push(NamedParticle {
                    path: compiled(&norm),
                    set,
                });
                particle_count += 1;
            }
        }
    }

    let mut model_geom_cache: BTreeMap<String, ModelCombatGeom> = BTreeMap::new();
    let mut model_windup_cache: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unit_combat_meta: Vec<UnitCombatMeta> = Vec::new();
    for template in catalog.iter() {
        if options.include_particles && cooked_appearances.contains(&template.name) {
            let mut particles = match template.model.as_deref().map(normalize_asset_path) {
                Some(model) => match model_windup_cache.entry(model) {
                    Entry::Occupied(known) => known.get().clone(),
                    Entry::Vacant(new) => {
                        let started = attack_animation_particles(&install, new.key())?;
                        new.insert(started).clone()
                    }
                },
                None => BTreeSet::new(),
            };
            particles.extend(template.windup_particles.iter().cloned());
            for path in particles {
                let path = normalize_asset_path(&path);
                if install.contains_resource(&path) {
                    let set = plan.particle(&path, Class::Hero)?;
                    let hero = hero_name_to_id.get(&template.name).copied();
                    roots.own(hero, &template.name, set.id());
                    particle_count += 1;
                }
            }
        }
        let mut projectile_path = None;
        let mut projectile_set = None;
        if options.include_particles
            && cooked_appearances.contains(&template.name)
            && let Some(raw_proj) = template.projectile_model.as_deref()
        {
            let norm = normalize_asset_path(raw_proj);
            if install.contains_resource(&norm) {
                let link = plan.particle(&norm, Class::Hero)?;
                let hero = hero_name_to_id.get(&template.name).copied();
                roots.own(hero, &template.name, link.id());
                projectile_path = Some(compiled(&norm));
                projectile_set = Some(link);
                particle_count += 1;
            }
        }
        let geom = template
            .model
            .as_deref()
            .filter(|_| cooked_appearances.contains(&template.name))
            .map(|raw_model| {
                let norm = normalize_asset_path(raw_model);
                *model_geom_cache
                    .entry(norm.clone())
                    .or_insert_with(|| extract_model_combat_geom(&install, &norm))
            })
            .unwrap_or_default();
        const INV_Q16: f64 = 1.0 / 65536.0;
        let scale_f = super::math::fmul(f64::from(template.scale.q16()), INV_Q16);
        let scaled_i16 = |opt: Option<f32>| -> Option<i16> {
            let v = libm::round(super::math::fmul(f64::from(opt?), scale_f));
            (v.is_finite() && v >= 1.0 && v <= f64::from(i16::MAX)).then_some(v as i16)
        };
        let attack_attach_z = scaled_i16(geom.attack_attach_z);
        let hitloc_z = scaled_i16(geom.hitloc_z);
        let bounds_height = scaled_i16(geom.bounds_height);
        let bounds_radius = scaled_i16(geom.bounds_radius);
        if template.health_bar_offset.is_some()
            || template.ring_radius.is_some()
            || attack_attach_z.is_some()
            || hitloc_z.is_some()
            || bounds_height.is_some()
            || bounds_radius.is_some()
            || template.projectile_collision_size.is_some()
            || !template.windup_particles.is_empty()
            || projectile_set.is_some()
        {
            unit_combat_meta.push(UnitCombatMeta {
                name: template.name.clone(),
                health_bar_offset: template.health_bar_offset,
                ring_radius: template.ring_radius,
                attack_attach_z,
                hitloc_z,
                bounds_height,
                bounds_radius,
                projectile_collision_size: template.projectile_collision_size,
                windup_particles: template.windup_particles.clone(),
                projectile_path,
                projectile_set,
            });
        }
    }
    unit_combat_meta.sort_by(|a, b| a.name.cmp(&b.name));
    unit_combat_meta.dedup_by(|a, b| a.name == b.name);

    if options.include_audio
        && let Some(cooked_audio) = cook_sound_bank(
            &install,
            SoundCookInput {
                hero_scripts: &cook_hero_scripts,
                selected_heroes: &selected_heroes,
                hero_abilities: &hero_abilities,
                abilities: &abilities,
                ability_ids: &ability_ids,
            },
            &mut plan,
            &mut sound_count,
        )?
    {
        sound_bank = Some(cooked_audio.bank);
        roots.boot.insert(cooked_audio.bank.id());
        for (hero_name, clip_links) in cooked_audio.hero_clips {
            if let Some(&hero_id) = hero_name_to_id.get(&hero_name)
                && let Some(hero_entry) = roots.heroes.get_mut(&hero_id)
            {
                for link in clip_links {
                    hero_entry.roots.insert(link.id());
                }
            } else {
                for link in clip_links {
                    roots.match_core.insert(link.id());
                }
            }
        }
        for link in cooked_audio.shared_clips {
            roots.match_core.insert(link.id());
        }
    }

    let boot_descriptor = BootDescriptor {
        primary_map_id,
        maps,
        hud_layouts,
        hud_layout_manifest,
        fonts,
        locales,
        hero_art,
        default_keymap,
        sound_bank,
        hero_meta,
        appearances,
        default_portrait,
        scene_worlds,
        ui_particles,
    };
    let hero_demo = if options.include_hud {
        super::hero_demo::cook_hero_demo_addon(&install, &mut plan, &mut roots.match_core)?
    } else {
        None
    };

    let match_descriptor = MatchDescriptor {
        minimap,
        minimap_art,
        ability_icons,
        item_icons,
        shop_catalog,
        ability_particles,
        unit_combat_meta,
        selection_particles,
        hero_demo,
    };
    roots.boot_descriptor = Some(plan.set_boot_descriptor(boot_descriptor.clone()));
    roots.match_descriptor = Some(plan.set_match_descriptor(match_descriptor.clone()));

    let digest_refs: Vec<(&str, &Path)> = digest_files
        .iter()
        .map(|(label, path)| (label.as_str(), path.as_path()))
        .collect();
    let digest = mount_digest(&digest_refs)?;
    let cooked = plan.cook_partitioned(&install, digest, options.codec, |writer| {
        partition::build_partition_layout(writer, &roots)
    })?;
    let pack = Pack::open_manifest(
        &cooked.store.manifest,
        Some(cooked.store.root_b3),
        Some(cooked.identity),
    )?;
    let audit = partition::audit_partition(&pack, &cooked.store, Some(&roots));
    if audit.unreachable_buckets != 0 {
        return Err(Error::Invalid("partition: unreachable buckets"));
    }
    if audit.cross_hero_dep_edges != 0 {
        return Err(Error::Invalid("partition: cross-hero dep edges"));
    }
    if audit.cross_map_bleed_buckets != 0 {
        return Err(Error::Invalid("partition: cross-map bleed"));
    }
    if audit.hero_map_bleed_buckets != 0 {
        return Err(Error::Invalid("partition: hero->map bleed"));
    }
    if audit.menu_match_bleed_edges != 0 {
        return Err(Error::Invalid("partition: menu->match bleed"));
    }
    if audit.unclosed_plan_buckets != 0 {
        return Err(Error::Invalid("partition: unclosed screen plan"));
    }
    if audit.uncovered_lookup_roots != 0 {
        return Err(Error::Invalid("partition: uncovered lookup root"));
    }

    let mut kind_counts = BTreeMap::new();
    let mut total_entries = 0usize;
    for (kind, present) in pack.slots() {
        if present {
            *kind_counts.entry(kind).or_insert(0) += 1;
            total_entries += 1;
        }
    }
    let pack_graph = pack.graph();
    let raw_bytes = pack.raw_bytes();
    let stored_bytes = cooked.store.manifest.len() as u64
        + cooked
            .store
            .bundles
            .iter()
            .map(|b| b.bytes.len() as u64)
            .sum::<u64>();
    let bucket_count = cooked.store.bundles.len();
    let hud_layout_count = boot_descriptor.hud_layouts.len();
    let font_count = boot_descriptor.fonts.len();
    let locale_count = boot_descriptor.locales.len();

    Ok(CookReport {
        cooked,
        boot_descriptor,
        match_descriptor,
        audit,
        pack_graph,
        raw_bytes,
        stored_bytes,
        bucket_count,
        total_entries,
        kind_counts,
        hero_count,
        unit_count,
        hud_layout_count,
        font_count,
        locale_count,
        particle_count,
        sound_count,
    })
}

fn hero_model_subdir(model_path: &str) -> Option<String> {
    let norm = normalize_asset_path(model_path);
    let rest = norm.strip_prefix("models/heroes/")?;
    let (dir, _) = rest.split_once('/')?;
    (!dir.is_empty()).then(|| dir.to_owned())
}

fn resolve_heroes(catalog: &Catalog, selection: &HeroSelection) -> Result<Vec<String>> {
    match selection {
        HeroSelection::All => Ok(catalog
            .iter()
            .filter(|t| t.hero.is_some())
            .map(|t| t.name.clone())
            .collect()),
        HeroSelection::List(names) => {
            let mut out = Vec::new();
            let mut seen = BTreeSet::new();
            for raw in names {
                let query = raw.trim().to_ascii_lowercase();
                if query.is_empty() {
                    continue;
                }
                let matched = catalog
                    .iter()
                    .filter(|t| t.hero.is_some())
                    .find(|t| {
                        t.name.eq_ignore_ascii_case(&query)
                            || t.name
                                .to_ascii_lowercase()
                                .ends_with(&format!("_hero_{query}"))
                    })
                    .ok_or(Error::Invalid("unknown hero name"))?;
                if seen.insert(matched.name.clone()) {
                    out.push(matched.name.clone());
                }
            }
            Ok(out)
        }
    }
}

fn schedule_minimap_art(install: &Install, plan: &mut Plan) -> Result<MinimapArt> {
    let mut hud_textures: Vec<(String, String)> = install
        .entries()
        .filter(|e| e.dir() == "materials/vgui/hud" && e.ext() == "vtex_c")
        .map(|e| (e.name().to_owned(), e.path()))
        .collect();
    hud_textures.sort();
    let mut pick = |prefix: &str| -> Result<Option<Link<Texture>>> {
        let Some((_, path)) = hud_textures
            .iter()
            .find(|(name, _)| name.starts_with(prefix))
        else {
            return Ok(None);
        };
        Ok(Some(plan.texture(path, Class::Interface, Role::Colour)?))
    };
    Ok(MinimapArt {
        tower: pick("minimap_tower_psd_")?,
        barracks: pick("minimap_racks90_psd_")?,
        ancient: pick("minimap_ancient_psd_")?,
        building: pick("minimap_miscbuilding_psd_")?,
        ward_obs: pick("minimap_ward_obs_psd_")?,
        ward_sentry: pick("minimap_ward_invis_psd_")?,
        courier: pick("minimap_courier_psd_")?,
        rune: pick("minimap_plaincircle_psd_")?,
        ping: pick("ping_minimap_psd_")?,
    })
}

fn schedule_minimap(
    install: &Install,
    overview: Option<&MapOverview>,
    plan: &mut Plan,
    digest_files: &mut Vec<(String, PathBuf)>,
) -> Result<Option<Link<Texture>>> {
    let candidates = overview
        .into_iter()
        .flat_map(|o| [o.simple_material.as_deref(), o.material.as_deref()])
        .flatten();
    for raw_vmat in candidates {
        let vmat_path = compiled(raw_vmat);
        if !install.contains(&vmat_path) {
            continue;
        }
        let bytes = install.read(&vmat_path)?;
        let resource = Resource::parse(&bytes)?;
        let mat = heatel::material::Source2Material::read(&resource, &mut Budget::new(1 << 20))?;
        let Some(color) = mat.texture("g_tColor") else {
            continue;
        };
        if install.contains_resource(color) {
            let compiled_tex = compiled(color);
            if let Some(loose) = install.loose_file(&compiled_tex) {
                digest_files.push((format!("loose/{compiled_tex}"), loose));
            }
            return Ok(Some(plan.texture(color, Class::Interface, Role::Colour)?));
        }
    }
    Ok(None)
}

struct SoundCookInput<'a> {
    hero_scripts: &'a [NamedPath],
    selected_heroes: &'a [String],
    hero_abilities: &'a BTreeMap<String, BTreeSet<String>>,
    abilities: &'a BTreeSet<String>,
    ability_ids: &'a BTreeMap<&'static str, AbilityId>,
}

struct CookedSoundBank {
    bank: Link<SoundBank>,
    hero_clips: BTreeMap<String, Vec<Link<SourceSound>>>,
    shared_clips: Vec<Link<SourceSound>>,
}

fn cook_sound_bank(
    install: &Install,
    input: SoundCookInput<'_>,
    plan: &mut Plan,
    sound_count: &mut usize,
) -> Result<Option<CookedSoundBank>> {
    let SoundCookInput {
        hero_scripts,
        selected_heroes,
        hero_abilities,
        abilities,
        ability_ids,
    } = input;
    let mixers_path = "scripts/soundmixers.txt";
    let manifest_root = "soundevents/soundevents_manifest.vrman_c";
    if !install.contains(mixers_path) || !install.contains(manifest_root) {
        return Ok(None);
    }
    let mixers_bytes = install.read(mixers_path)?;
    let vmix_path = "sounds/graphs/__main__.vmix_c";
    let vmix_bytes = install
        .contains(vmix_path)
        .then(|| install.read(vmix_path))
        .transpose()?;
    let routing = gemdota2_audio::Routing::read(&mixers_bytes, vmix_bytes.as_deref())
        .map_err(|_| Error::Invalid("sound routing"))?;

    let mut read = |path: &str| -> std::result::Result<Vec<u8>, String> {
        if install.contains(path) {
            install.read(path).map_err(|e| e.to_string())
        } else {
            let comp = compiled(path);
            install.read(&comp).map_err(|e| e.to_string())
        }
    };
    let mut cooker = gemdota2_audio::Cooker::default();
    cooker
        .load(&mut read, manifest_root)
        .map_err(|_| Error::Invalid("sound manifest"))?;
    for hero in hero_scripts {
        cooker
            .npc(&mut read, &hero.path, &hero.name)
            .map_err(|_| Error::Invalid("hero sound script"))?;
    }

    let mut bindings =
        gemdota2_audio::Bindings::read(&mut read).map_err(|_| Error::Invalid("sound bindings"))?;
    bindings.resolve(&cooker);

    let known_events: BTreeSet<String> = cooker.graph.event_names().map(str::to_owned).collect();
    let mut bound_ability_set = BTreeSet::new();
    let mut event_names = BTreeSet::new();
    for ab_key in abilities {
        let Some(&ab_id) = ability_ids.get(ab_key.as_str()) else {
            continue;
        };
        let mut found = false;
        for name in bindings.events(gemdota2_audio::Trigger::AbilityCast, ab_key) {
            if known_events.contains(name) {
                event_names.insert(name.to_owned());
                found = true;
            }
        }
        if found {
            bound_ability_set.insert(ab_id.0);
        }
    }
    for hero_key in selected_heroes {
        for trigger in [
            gemdota2_audio::Trigger::PreAttack,
            gemdota2_audio::Trigger::AttackLaunched,
            gemdota2_audio::Trigger::ProjectileImpact,
            gemdota2_audio::Trigger::Death,
        ] {
            for name in bindings.events(trigger, hero_key) {
                if known_events.contains(name) {
                    event_names.insert(name.to_owned());
                }
            }
        }
    }
    let bound_abilities: Vec<u16> = bound_ability_set.into_iter().collect();
    if event_names.is_empty() {
        return Ok(None);
    }

    let roots: Vec<&str> = event_names.iter().map(String::as_str).collect();
    let catalog = gemdota2_audio::Catalog::compile(&cooker.graph, routing, roots)
        .map_err(|_| Error::Invalid("sound catalog"))?;
    let catalog = std::sync::Arc::new(catalog);

    let mut scheduled_clips: BTreeMap<String, Link<SourceSound>> = BTreeMap::new();
    let mut clip_id_to_link: BTreeMap<gemdota2_audio::ClipId, Link<SourceSound>> = BTreeMap::new();
    for clip_id in catalog.clips() {
        let clip_path = catalog.path(clip_id);
        let target = compiled(clip_path);
        if let Some(&existing) = scheduled_clips.get(&target) {
            clip_id_to_link.insert(clip_id, existing);
        } else if install.contains_resource(clip_path) {
            let link = plan.source_sound(clip_path)?;
            scheduled_clips.insert(target, link);
            clip_id_to_link.insert(clip_id, link);
            *sound_count += 1;
        }
    }

    // Attribute each sound clip to its owning hero(es) (if no non-hero subject uses it);
    // `partition.rs` then deduplicates small 2–5 hero clips and promotes >=6 hero clips
    // into `match_core`, matching textures and particles uniformly.
    let mut clip_heroes: BTreeMap<Link<SourceSound>, BTreeSet<String>> = BTreeMap::new();
    let mut non_hero_links: BTreeSet<Link<SourceSound>> = BTreeSet::new();
    let owned_abilities: BTreeSet<&str> = hero_abilities
        .values()
        .flat_map(|set| set.iter().map(String::as_str))
        .collect();
    let collect_subject_clips = |subject: &str, out: &mut BTreeSet<gemdota2_audio::ClipId>| {
        for ev_name in bindings.events_for_subject(subject) {
            if let Some(ev_id) = catalog.event(ev_name) {
                catalog.reachable_clips(ev_id, out);
            }
        }
    };
    for hero_key in selected_heroes {
        let mut ids = BTreeSet::new();
        collect_subject_clips(hero_key, &mut ids);
        if let Some(ab_set) = hero_abilities.get(hero_key) {
            for ab_key in ab_set {
                collect_subject_clips(ab_key, &mut ids);
            }
        }
        for cid in ids {
            if let Some(&link) = clip_id_to_link.get(&cid) {
                clip_heroes
                    .entry(link)
                    .or_default()
                    .insert(hero_key.clone());
            }
        }
    }
    for ab_key in abilities {
        if owned_abilities.contains(ab_key.as_str()) {
            continue;
        }
        let mut ids = BTreeSet::new();
        collect_subject_clips(ab_key, &mut ids);
        for cid in ids {
            if let Some(&link) = clip_id_to_link.get(&cid) {
                non_hero_links.insert(link);
            }
        }
    }

    let mut hero_clips: BTreeMap<String, Vec<Link<SourceSound>>> = BTreeMap::new();
    let mut shared_clips: Vec<Link<SourceSound>> = Vec::new();
    for &link in scheduled_clips.values() {
        if !non_hero_links.contains(&link)
            && let Some(owners) = clip_heroes.get(&link)
            && !owners.is_empty()
        {
            for hero in owners {
                hero_clips.entry(hero.clone()).or_default().push(link);
            }
        } else {
            shared_clips.push(link);
        }
    }

    let encoded = gemdota2_audio::SoundBank {
        catalog,
        bindings,
        bound_abilities,
    }
    .encode()
    .map_err(|_| Error::Invalid("sound bank encoding"))?;
    let bank = plan.sound_bank(encoded)?;
    *sound_count += 1;
    Ok(Some(CookedSoundBank {
        bank,
        hero_clips,
        shared_clips,
    }))
}

/// Inspect compiled `.vpcf_c` external references once to distinguish multi-layer
/// ability root particle trees from child sub-systems (`*_b.vpcf`, `*_c.vpcf`, etc.).
fn inspect_particle_roots(
    install: &Install,
    precached: &BTreeSet<String>,
) -> (BTreeMap<String, usize>, BTreeSet<String>) {
    let mut child_counts = BTreeMap::new();
    let mut referenced_children = BTreeSet::new();
    for path in precached {
        let comp = compiled(path);
        let Ok(bytes) = install.read(&comp) else {
            continue;
        };
        let Ok(res) = Resource::parse(&bytes) else {
            continue;
        };
        let Ok(refs) = res.external_refs() else {
            continue;
        };
        let mut count = 0usize;
        for entry in refs {
            let child = compiled(&entry.name);
            if child.ends_with(".vpcf_c") && child != comp {
                count += 1;
                referenced_children.insert(child);
            }
        }
        child_counts.insert(comp, count);
    }
    (child_counts, referenced_children)
}

fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let (mut i, mut j, mut edits) = (0usize, 0usize, 0u8);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else {
            edits += 1;
            if edits > 1 {
                return false;
            }
            if short.len() == long.len() {
                i += 1;
                j += 1;
            } else {
                j += 1;
            }
        }
    }
    true
}

struct ParticleCookInput<'a> {
    selected_heroes: &'a [String],
    hero_base_models: &'a BTreeMap<String, String>,
    hero_particle_dirs: &'a mut BTreeMap<String, BTreeSet<String>>,
    hero_precached_particles: &'a BTreeMap<String, BTreeSet<String>>,
    hero_abilities: &'a BTreeMap<String, BTreeSet<String>>,
    abilities: &'a BTreeSet<String>,
    ability_particle_map: &'a BTreeMap<String, Vec<String>>,
}

fn cook_ability_particles(
    install: &Install,
    input: ParticleCookInput<'_>,
    plan: &mut Plan,
    ability_particles: &mut Vec<ParticleBinding>,
    particle_count: &mut usize,
) -> Result<BTreeMap<String, String>> {
    let ParticleCookInput {
        selected_heroes,
        hero_base_models,
        hero_particle_dirs,
        hero_precached_particles,
        hero_abilities,
        abilities,
        ability_particle_map,
    } = input;
    let mut vpk_particle_dirs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut neutral_particles = BTreeSet::new();
    for entry in install.entries() {
        let path = entry.path();
        if !path.ends_with(".vpcf_c") {
            continue;
        }
        let uncompiled = path.trim_end_matches("_c").to_owned();
        if uncompiled.starts_with("particles/neutral_fx/") {
            neutral_particles.insert(uncompiled.clone());
        }
        if let Some((dir, _)) = path.rsplit_once('/') {
            vpk_particle_dirs
                .entry(format!("{dir}/"))
                .or_default()
                .push(uncompiled);
        }
    }

    // Complete each hero's particle directory set purely from data (KV `ParticleFile`,
    // `particle_folder`, `precache`, `ProjectileModel`, and base `.vmdl_c` external refs).
    let mut inspected_particles = neutral_particles.clone();
    let mut per_hero_pool: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for hero_name in selected_heroes {
        let dirs = hero_particle_dirs.entry(hero_name.clone()).or_default();
        if let Some(model_path) = hero_base_models.get(hero_name)
            && let Ok(bytes) = install.read(&compiled(model_path))
            && let Ok(res) = Resource::parse(&bytes)
            && let Ok(refs) = res.external_refs()
        {
            for entry in refs {
                let norm = normalize_asset_path(&entry.name);
                if norm.ends_with(".vpcf")
                    && let Some(dir) = hero_particle_dir_of(&norm)
                {
                    dirs.insert(dir);
                }
            }
        }
        let pool = per_hero_pool.entry(hero_name.clone()).or_default();
        if let Some(prec) = hero_precached_particles.get(hero_name) {
            for p in prec {
                if !p.contains("/events/") {
                    pool.insert(p.clone());
                }
            }
        }
        for dir in dirs.iter() {
            for (vpk_dir, files) in &vpk_particle_dirs {
                if vpk_dir.starts_with(dir) {
                    for f in files {
                        pool.insert(f.clone());
                    }
                }
            }
        }
        inspected_particles.extend(pool.iter().cloned());
    }

    let (child_counts, child_refs) = inspect_particle_roots(install, &inspected_particles);
    let mut ability_owner: BTreeMap<&str, &str> = BTreeMap::new();
    for (hero_name, ab_set) in hero_abilities {
        for ab_key in ab_set {
            ability_owner
                .entry(ab_key.as_str())
                .or_insert(hero_name.as_str());
        }
    }

    for ab_key in abilities {
        let direct = ability_particle_map
            .get(ab_key)
            .and_then(|list| list.iter().find(|p| install.contains_resource(p)).cloned());
        let owner = ability_owner.get(ab_key.as_str()).copied();
        let pool = match owner {
            Some(hero) => per_hero_pool.get(hero),
            None => Some(&neutral_particles),
        };
        let chosen = direct.or_else(|| {
            let pool = pool?;
            find_ability_particle(pool, &child_counts, &child_refs, ab_key, owner)
        });
        if let Some(vpcf) = chosen
            && install.contains_resource(&vpcf)
        {
            let link = plan.particle(&vpcf, Class::Hero)?;
            ability_particles.push(ParticleBinding {
                ability: ab_key.clone(),
                path: compiled(&vpcf),
                set: link,
            });
            *particle_count += 1;
        }
    }
    Ok(ability_owner
        .into_iter()
        .map(|(ab, hero)| (ab.to_owned(), hero.to_owned()))
        .collect())
}

/// Extract ability-specific search words for `ability_key`, stripping the owning hero's prefix
/// and hero-identity words so hero-name tokens alone can never bind an unrelated effect.
#[must_use]
pub fn ability_specific_words(ability_key: &str, owner_hero: Option<&str>) -> Vec<String> {
    let needle = ability_key.to_ascii_lowercase();
    let hero_short = owner_hero
        .and_then(|h| h.split_once("_hero_").map(|(_, s)| s))
        .map(str::to_ascii_lowercase);
    let hero_compact = hero_short.as_deref().map(|s| s.replace('_', ""));
    let stripped = hero_short
        .as_deref()
        .and_then(|short| needle.strip_prefix(short).and_then(|r| r.strip_prefix('_')))
        .or_else(|| {
            hero_compact
                .as_deref()
                .and_then(|c| needle.strip_prefix(c).and_then(|r| r.strip_prefix('_')))
        })
        .unwrap_or(&needle);
    let hero_words: BTreeSet<&str> = hero_short
        .as_deref()
        .into_iter()
        .flat_map(|s| s.split('_'))
        .chain(hero_compact.as_deref())
        .filter(|w| !w.is_empty())
        .collect();
    let raw_words: Vec<&str> = stripped.split('_').filter(|w| w.len() >= 3).collect();
    let filtered: Vec<String> = raw_words
        .iter()
        .copied()
        .filter(|w| !hero_words.contains(w))
        .map(str::to_owned)
        .collect();
    if !filtered.is_empty() {
        return filtered;
    }
    raw_words.into_iter().map(str::to_owned).collect()
}

fn find_ability_particle(
    precached: &BTreeSet<String>,
    child_counts: &BTreeMap<String, usize>,
    referenced_children: &BTreeSet<String>,
    ability_key: &str,
    owner_hero: Option<&str>,
) -> Option<String> {
    let needle = ability_key.to_ascii_lowercase();
    let compact = needle.replace('_', "");
    let words = ability_specific_words(ability_key, owner_hero);
    if words.is_empty() {
        return None;
    }
    let suffix_compact = words.join("");
    let min_word_hits = if owner_hero.is_some() {
        1
    } else {
        words.len().min(2)
    };
    let allow_fuzzy = owner_hero.is_some();
    precached
        .iter()
        .filter_map(|p| {
            let comp = compiled(p);
            if referenced_children.contains(&comp) {
                return None;
            }
            let lower = p.to_ascii_lowercase();
            let file = lower.rsplit('/').next().unwrap_or(&lower);
            let stem = file.strip_suffix(".vpcf").unwrap_or(file);
            if stem.contains("unused")
                || stem.contains("loadout")
                || stem.contains("hero_effect")
                || stem.contains("status_effect")
            {
                return None;
            }
            let file_compact = stem.replace('_', "");
            let exact = stem.contains(&needle)
                || file_compact.contains(&compact)
                || (suffix_compact.len() >= 5 && file_compact.contains(&suffix_compact));
            let tokens: Vec<&str> = stem.split('_').filter(|t| !t.is_empty()).collect();
            let hits = words
                .iter()
                .filter(|w| {
                    stem.contains(w.as_str())
                        || (allow_fuzzy
                            && w.len() >= 5
                            && tokens
                                .iter()
                                .any(|&t| t.len() >= 5 && within_one_edit(w, t)))
                })
                .count();
            if !exact && hits < min_word_hits {
                return None;
            }
            let children = child_counts.get(&comp).copied().unwrap_or(0);
            Some((
                exact,
                hits,
                children > 0,
                children,
                std::cmp::Reverse(p.len()),
                p,
            ))
        })
        .max()
        .map(|(_, _, _, _, _, p)| p.clone())
}

/// Authoritative per-hero ability kit derived once from `dotaoss_core` (`HEROES`, `hero_def`,
/// `hero_data`, `ability_def`) and shared by cook, `roster_audit`, and E2E `roster_sweep`.
pub struct HeroKit {
    pub id: dotaoss_proto::HeroId,
    pub key: &'static str,
    pub visible_abilities: Vec<(AbilityId, &'static str)>,
    pub core_abilities: Vec<&'static str>,
}

/// Build the full authoritative 128-hero ability kit list from `dotaoss_core::HEROES`.
#[must_use]
pub fn all_hero_kits() -> Vec<HeroKit> {
    dotaoss_core::HEROES
        .iter()
        .map(|h| {
            let mut visible = Vec::new();
            let mut seen_visible = BTreeSet::new();
            let mut core = Vec::new();
            let mut seen_core = BTreeSet::new();
            if let Some(def) = dotaoss_core::hero_def(h.id) {
                for &ab_id in def.abilities.iter().chain(&def.innate) {
                    if let Some(ab_def) = dotaoss_core::ability_def(ab_id)
                        && !ab_def.retired
                        && !ab_def.key.is_empty()
                    {
                        if seen_core.insert(ab_def.key) {
                            core.push(ab_def.key);
                        }
                        if (!ab_def.hidden
                            || ab_def.granted_by_scepter
                            || ab_def.granted_by_shard
                            || ab_def.innate)
                            && seen_visible.insert(ab_id)
                        {
                            visible.push((ab_id, ab_def.key));
                        }
                    }
                }
            }
            if let Some(data) = dotaoss_core::hero_data(h.id) {
                for &ab_key in data.abilities.iter().chain(data.script_slots) {
                    if ab_key.is_empty()
                        || ab_key == "generic_hidden"
                        || ab_key.starts_with("special_bonus_")
                    {
                        continue;
                    }
                    if let Some(ab_id) = AbilityId::from_key(ab_key)
                        && let Some(ab_def) = dotaoss_core::ability_def(ab_id)
                        && !ab_def.retired
                    {
                        if seen_core.insert(ab_def.key) {
                            core.push(ab_def.key);
                        }
                        if (!ab_def.hidden
                            || ab_def.granted_by_scepter
                            || ab_def.granted_by_shard
                            || ab_def.innate)
                            && seen_visible.insert(ab_id)
                        {
                            visible.push((ab_id, ab_def.key));
                        }
                    }
                }
            }
            HeroKit {
                id: h.id,
                key: h.key,
                visible_abilities: visible,
                core_abilities: core,
            }
        })
        .collect()
}

/// Count resident `Appearance` entries in a pack index.
pub fn count_appearances(pack: &Pack) -> usize {
    pack.keys::<Appearance>().count()
}

fn collect_hero_abilities(hero_name: &str, out: &mut BTreeSet<String>) {
    if let Some(kit) = all_hero_kits().into_iter().find(|k| k.key == hero_name) {
        for key in kit.core_abilities {
            out.insert(key.to_owned());
        }
    }
}

fn normalize_asset_path(raw: &str) -> String {
    raw.replace('\\', "/").to_ascii_lowercase()
}

fn insert_particle_folders(raw: &str, dirs: &mut BTreeSet<String>) {
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut dir = normalize_asset_path(trimmed);
        if !dir.ends_with('/') {
            dir.push('/');
        }
        dirs.insert(dir);
    }
}

fn collect_precache_particles(
    kv: &heatel::keyvalues::Kv,
    mut hero_dirs: Option<&mut BTreeSet<String>>,
    mut on_particle: impl FnMut(String),
    depth_err: &'static str,
) -> Result<()> {
    kv.walk_blocks(|key, rows| {
        if key == "precache" {
            for (field, value) in rows.children() {
                let Some(val) = value.as_str() else {
                    continue;
                };
                if field == "particle" {
                    let norm = normalize_asset_path(val);
                    if let Some(dirs) = hero_dirs.as_deref_mut()
                        && let Some(dir) = hero_particle_dir_of(&norm)
                    {
                        dirs.insert(dir);
                    }
                    on_particle(norm);
                } else if field == "particle_folder"
                    && let Some(dirs) = hero_dirs.as_deref_mut()
                {
                    insert_particle_folders(val, dirs);
                }
            }
        }
        Ok(())
    })
    .map_err(|_| Error::Invalid(depth_err))
}

fn hero_particle_dir_of(norm_vpcf: &str) -> Option<String> {
    let (dir, _) = norm_vpcf.rsplit_once('/')?;
    dir.contains("/heroes/").then(|| format!("{dir}/"))
}

fn scan_ability_kv_block(
    block: &heatel::keyvalues::Kv,
    texture_names: &mut BTreeMap<String, String>,
    innate_keys: &mut BTreeSet<String>,
    ability_particles: &mut BTreeMap<String, Vec<String>>,
    mut hero_dirs: Option<&mut BTreeSet<String>>,
) -> Result<()> {
    for (ab_name, ab_kv) in block.children() {
        if ab_kv.block().is_none() {
            continue;
        }
        if let Some(tex) = ab_kv.nonempty("AbilityTextureName") {
            texture_names.insert(ab_name.clone(), tex.to_owned());
        }
        if ab_kv.flag("Innate")
            || ab_kv
                .trimmed("AbilityBehavior")
                .is_some_and(|b| b.contains("INNATE_UI"))
        {
            innate_keys.insert(ab_name.clone());
        }
        collect_precache_particles(
            ab_kv,
            hero_dirs.as_deref_mut(),
            |norm| {
                ability_particles
                    .entry(ab_name.clone())
                    .or_default()
                    .push(norm);
            },
            "ability KV depth limit",
        )?;
    }
    Ok(())
}

fn resolve_ability_icon_path(
    install: &Install,
    ab_key: &str,
    texture_override: Option<&str>,
    is_innate: bool,
) -> Option<String> {
    const INNATE_ICON: &str = "panorama/images/hud/facets/innate_icon_png.vtex_c";
    if let Some(tex) = texture_override {
        let candidate = format!("panorama/images/spellicons/{tex}_png.vtex_c");
        if install.contains(&candidate) {
            return Some(candidate);
        }
    }
    let direct = format!("panorama/images/spellicons/{ab_key}_png.vtex_c");
    if install.contains(&direct) {
        return Some(direct);
    }
    if is_innate && install.contains(INNATE_ICON) {
        return Some(INNATE_ICON.to_owned());
    }
    None
}

fn resolve_item_icon_path(install: &Install, item_key: &str) -> Option<String> {
    const RECIPE_ICON: &str = "panorama/images/items/recipe_png.vtex_c";
    let short = item_key.strip_prefix("item_").unwrap_or(item_key);
    let specific = format!("panorama/images/items/{short}_png.vtex_c");
    if install.contains(&specific) {
        Some(specific)
    } else if short.starts_with("recipe_") && install.contains(RECIPE_ICON) {
        Some(RECIPE_ICON.to_owned())
    } else {
        None
    }
}

fn discover_panorama_scene_refs(
    install: &Install,
    layouts: &[String],
    layout_roots: &BTreeMap<String, u8>,
) -> (BTreeMap<String, bool>, BTreeMap<String, bool>) {
    let mut maps: BTreeMap<String, bool> = BTreeMap::new();
    let mut particles: BTreeMap<String, bool> = BTreeMap::new();
    for layout_path in layouts {
        let dash = (layout_roots.get(layout_path).copied().unwrap_or(0) & ROOT_DASHBOARD) != 0;
        let Ok(bytes) = install.read(layout_path) else {
            continue;
        };
        let mut budget = Budget::named("scene_refs");
        let Ok(layout) = read_layout_in(&bytes, &mut budget) else {
            continue;
        };
        let mut stack: Vec<&PanoramaPanel> = Vec::new();
        if let Some(root) = &layout.root {
            stack.push(root);
        }
        for snippet in &layout.snippets {
            stack.push(&snippet.panel);
        }
        while let Some(panel) = stack.pop() {
            let kind = panel.kind.as_str();
            if kind == "DOTAScenePanel" || kind == "DOTAParticleScenePanel" {
                for attr in &panel.attributes {
                    if attr.name.eq_ignore_ascii_case("map")
                        && let Some(map) =
                            gemdota2_assets::descriptor::normalize_scene_map_name(&attr.value)
                    {
                        maps.entry(map).and_modify(|d| *d |= dash).or_insert(dash);
                    } else if (attr.name.eq_ignore_ascii_case("particleName")
                        || attr.name.eq_ignore_ascii_case("particle"))
                        && let Some(path) =
                            gemdota2_assets::descriptor::normalize_ui_particle_path(&attr.value)
                    {
                        particles
                            .entry(path)
                            .and_modify(|d| *d |= dash)
                            .or_insert(dash);
                    }
                }
            }
            stack.extend(panel.children.iter());
        }
    }
    (maps, particles)
}

fn parse_entity_vec3(entity: &Value, key: &str) -> Option<[f32; 3]> {
    if let Some(arr) = entity.get(key).and_then(Value::f32_array::<3>) {
        return arr.iter().all(|v| v.is_finite()).then_some(arr);
    }
    let text = entity.text(key)?;
    let mut parts = text.split_ascii_whitespace();
    let x = parts.next()?.parse::<f32>().ok()?;
    let y = parts.next()?.parse::<f32>().ok()?;
    let z = parts.next()?.parse::<f32>().ok()?;
    (parts.next().is_none() && [x, y, z].iter().all(|v| v.is_finite())).then_some([x, y, z])
}

fn parse_entity_f32(entity: &Value, keys: &[&str]) -> Option<f32> {
    keys.iter().find_map(|&k| {
        entity
            .get(k)
            .and_then(Value::finite_f32)
            .or_else(|| entity.text(k).and_then(|s| s.parse::<f32>().ok()))
            .filter(|v| v.is_finite())
    })
}

fn parse_entity_bool(entity: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|&k| match entity.get(k) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Int(n)) => Some(*n != 0),
        Some(Value::UInt(n)) => Some(*n != 0),
        Some(Value::String(s)) => match s.trim() {
            "1" | "true" | "True" | "TRUE" => Some(true),
            "0" | "false" | "False" | "FALSE" => Some(false),
            _ => None,
        },
        _ => None,
    })
}

fn normalize_entity_targetname(raw: &str) -> &str {
    // Source 2 compiled entity lumps prefix prefab-scoped targetnames with `[PR#]`.
    raw.strip_prefix("[PR#]").unwrap_or(raw)
}

fn extract_scene_world_entities(
    install: &Install,
    world_path: &str,
    plan: &mut Plan,
) -> (Vec<SceneCamera>, Vec<SceneParticleEmitter>) {
    let mut cameras = Vec::new();
    let mut particles = Vec::new();
    let keys = heatel::world::EntityKeyTable::with_defaults(&[
        "FOV",
        "ZNear",
        "ZFar",
        "UseScreenAspectRatio",
        "start_active",
        "targetname",
    ]);
    let Ok(lumps) = install.entities_with_keys(world_path, &keys) else {
        return (cameras, particles);
    };
    for lump in lumps {
        for entity in lump.entities {
            let Some(classname) = entity.text("classname") else {
                continue;
            };
            if classname == "point_camera" {
                let Some(origin) = parse_entity_vec3(&entity, "origin") else {
                    continue;
                };
                let angles = if entity.get("angles").is_some() {
                    let Some(parsed) = parse_entity_vec3(&entity, "angles") else {
                        continue;
                    };
                    parsed
                } else {
                    [0.0; 3]
                };
                // Source 2 `point_camera` entity FGD defaults when omitted: FOV=90, ZNear=4, ZFar=10000.
                let fov = parse_entity_f32(&entity, &["FOV", "fov"])
                    .filter(|f| (1.0..180.0).contains(f))
                    .unwrap_or(90.0);
                let near = parse_entity_f32(&entity, &["ZNear", "znear"])
                    .filter(|&v| v > 0.0)
                    .unwrap_or(4.0);
                let far = parse_entity_f32(&entity, &["ZFar", "zfar"])
                    .filter(|&v| v > near)
                    .unwrap_or(near.max(10_000.0));
                let use_screen_aspect =
                    parse_entity_bool(&entity, &["UseScreenAspectRatio", "usescreenaspectratio"])
                        .unwrap_or(true);
                let name =
                    normalize_entity_targetname(entity.text("targetname").unwrap_or_default())
                        .to_owned();
                if cameras.len() < 256 && name.len() <= 128 {
                    cameras.push(SceneCamera {
                        name,
                        origin,
                        angles,
                        fov,
                        near,
                        far,
                        use_screen_aspect,
                    });
                }
            } else if classname == "info_particle_system"
                && parse_entity_bool(&entity, &["start_active"]).unwrap_or(true)
                && let Some(effect_raw) = entity.text("effect_name")
                && let Some(effect_path) =
                    gemdota2_assets::descriptor::normalize_ui_particle_path(effect_raw)
                && install.contains_resource(&effect_path)
                && particles.len() < 1024
                && let Some(origin) = parse_entity_vec3(&entity, "origin")
                && let Ok(set) = plan.particle(&effect_path, Class::Hero)
            {
                particles.push(SceneParticleEmitter {
                    path: effect_path,
                    set,
                    origin,
                });
            }
        }
    }
    (cameras, particles)
}

/// The particle systems a model's attack animations start.
fn attack_animation_particles(install: &Install, model: &str) -> Result<BTreeSet<String>> {
    let graph = install.resource(model, |file| Ok(SequenceGraph::read_lazy(file)?));
    let graph = graph.map_err(|source| Error::Import {
        path: model.to_owned(),
        source: Box::new(source),
    })?;
    Ok([ATTACK_ACTIVITY, SECOND_ATTACK_ACTIVITY]
        .into_iter()
        .filter_map(|name| graph.activity(name))
        .flat_map(|activity| graph.activity_particles(activity))
        .map(str::to_owned)
        .collect())
}

#[derive(Clone, Copy, Default)]
struct ModelCombatGeom {
    attack_attach_z: Option<f32>,
    hitloc_z: Option<f32>,
    bounds_height: Option<f32>,
    bounds_radius: Option<f32>,
}

fn rotate_quat_vec3(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    use super::math::{fadd, fmul, fsub};
    let [x, y, z, w] = q.map(f64::from);
    let [vx, vy, vz] = v.map(f64::from);
    let tx = fmul(2.0, fsub(fmul(y, vz), fmul(z, vy)));
    let ty = fmul(2.0, fsub(fmul(z, vx), fmul(x, vz)));
    let tz = fmul(2.0, fsub(fmul(x, vy), fmul(y, vx)));
    [
        fadd(fadd(vx, fmul(w, tx)), fsub(fmul(y, tz), fmul(z, ty))) as f32,
        fadd(fadd(vy, fmul(w, ty)), fsub(fmul(z, tx), fmul(x, tz))) as f32,
        fadd(fadd(vz, fmul(w, tz)), fsub(fmul(x, ty), fmul(y, tx))) as f32,
    ]
}

fn rig_attachment_z(rig: &heatel::model::ModelRig, name: &str) -> Option<f32> {
    use super::math::{fadd, fmul};
    let att = rig
        .attachments
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(name))?;
    let inf = att
        .influences
        .iter()
        .max_by(|a, b| a.weight.total_cmp(&b.weight))?;
    let mut pos = inf.position;
    let mut cursor = inf.bone;
    for _ in 0..rig.bones.len() {
        let Some(idx) = cursor else {
            break;
        };
        let bone = rig.bones.get(idx)?;
        let bs = f64::from(bone.scale);
        let scaled = [
            fmul(f64::from(pos[0]), bs) as f32,
            fmul(f64::from(pos[1]), bs) as f32,
            fmul(f64::from(pos[2]), bs) as f32,
        ];
        let rot = rotate_quat_vec3(bone.rotation, scaled);
        pos = [
            fadd(f64::from(rot[0]), f64::from(bone.position[0])) as f32,
            fadd(f64::from(rot[1]), f64::from(bone.position[1])) as f32,
            fadd(f64::from(rot[2]), f64::from(bone.position[2])) as f32,
        ];
        cursor = bone.parent;
    }
    (pos[2].is_finite() && pos[2] > 0.0).then_some(pos[2])
}

fn extract_model_combat_geom(install: &Install, raw_model_path: &str) -> ModelCombatGeom {
    let path = compiled(raw_model_path);
    let Ok(bytes) = install.read(&path) else {
        return ModelCombatGeom::default();
    };
    let Ok(resource) = Resource::parse(&bytes) else {
        return ModelCombatGeom::default();
    };
    let mut out = ModelCombatGeom::default();
    if let Ok(rig) = heatel::model::ModelRig::read(&resource) {
        out.attack_attach_z = rig_attachment_z(&rig, "attach_attack1")
            .or_else(|| rig_attachment_z(&rig, "attach_attack2"));
        out.hitloc_z = rig_attachment_z(&rig, "attach_hitloc");
    }
    if let Ok(Some([min, max])) = heatel::model::Model::hitbox_bounds(&resource) {
        if max[2].is_finite() && max[2] > 0.0 {
            out.bounds_height = Some(max[2]);
        }
        let rad = min[0]
            .abs()
            .max(max[0].abs())
            .max(min[1].abs())
            .max(max[1].abs());
        if rad.is_finite() && rad > 0.0 {
            out.bounds_radius = Some(rad);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_items_resolve_to_stock_recipe_texture_and_boss_innate_layouts_exist() {
        let dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let core_dir = dir.parent().expect("dota parent").join("core");
        let install = Install::open(&dir)
            .expect("open install")
            .with_core(&core_dir)
            .expect("open core");
        assert_eq!(
            resolve_item_icon_path(&install, "item_recipe_magic_wand").as_deref(),
            Some("panorama/images/items/recipe_png.vtex_c")
        );
        let closure = PanoramaClosure::walk(&install).expect("walk panorama closure");
        for expected in [
            "innate_icon.vxml_c",
            "facet_icon.vxml_c",
            "dota_hud_roshan_timer.vxml_c",
            "dota_hud_tormentor_timer.vxml_c",
        ] {
            assert!(
                closure.layouts.iter().any(|p| p.ends_with(expected)),
                "expected cooked layout ending in {expected}"
            );
        }
    }

    #[test]
    fn scene_world_entities_decode_string_transforms_fov_and_start_active() {
        let dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let core_dir = dir.parent().expect("dota parent").join("core");
        let mut install = Install::open(&dir)
            .expect("open install")
            .with_core(&core_dir)
            .expect("open core");
        install
            .push_fallback_overlay("maps/scenes/home_button.vpk")
            .expect("push home_button fallback overlay");
        let mut plan = Plan::new(Tier::Bc, 0);
        let (cameras, particles) = extract_scene_world_entities(
            &install,
            "maps/scenes/home_button/world.vwrld_c",
            &mut plan,
        );
        assert_eq!(cameras.len(), 1, "expected shot_camera in home_button.vpk");
        let cam = &cameras[0];
        assert!(
            cam.origin[0].abs() > 100.0 && cam.origin[1].abs() > 50.0,
            "camera origin must decode from space-separated entity string, got {:?}",
            cam.origin
        );
        assert!(
            (cam.fov - 70.0).abs() < 1e-3,
            "hashed point_camera FOV must decode to 70.0, got {}",
            cam.fov
        );
        assert!(
            cam.near > 0.0 && cam.far > cam.near,
            "cooked point_camera clip planes must be positive ordered: near={} far={}",
            cam.near,
            cam.far
        );
        assert_eq!(
            particles.len(),
            1,
            "only start_active=true emitters should be admitted, got {:?}",
            particles.iter().map(|p| &p.path).collect::<Vec<_>>()
        );
        assert!(
            particles[0].origin[0] > 100.0 && particles[0].origin[2] > 50.0,
            "emitter origin must decode from space-separated entity string, got {:?}",
            particles[0].origin
        );
        let cosmetics = Cosmetics::read(&install).expect("read cosmetics + portraits.txt");
        let default_portrait = cosmetics
            .default_portrait(&mut plan)
            .expect("default portrait")
            .expect("default portrait must exist");
        assert!(
            !default_portrait.activity.is_empty(),
            "parse_ordered must extract DefaultActivity / PortraitAnimationActivity from portraits.txt"
        );
    }

    #[test]
    fn a_model_that_cannot_be_read_fails_by_name_and_does_not_pass_for_one_without_effects() {
        let name = format!("gemdota2_broken_model_{}", std::process::id());
        let loose = std::env::temp_dir().join(name);
        std::fs::create_dir_all(loose.join("models")).expect("make a directory");
        std::fs::write(loose.join("models/broken.vmdl_c"), b"no model").expect("write a file");
        let install = Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"))
            .and_then(|install| install.overlay_dir(&loose))
            .expect("open install");
        let started = attack_animation_particles(&install, "models/broken.vmdl");
        std::fs::remove_dir_all(&loose).expect("clean up");
        let error = started.expect_err("it is no model").to_string();
        assert!(error.contains("models/broken.vmdl"), "{error}");
    }

    #[test]
    fn panorama_scene_camera_targetname_strips_prefab_prefix() {
        let dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let core_dir = dir.parent().expect("dota parent").join("core");
        let mut install = Install::open(&dir)
            .expect("open install")
            .with_core(&core_dir)
            .expect("open core");
        install
            .push_fallback_overlay("maps/scenes/home_button.vpk")
            .expect("push home_button overlay");
        let mut plan = Plan::new(Tier::Bc, 0);
        let (cameras, particles) = extract_scene_world_entities(
            &install,
            "maps/scenes/home_button/world.vwrld_c",
            &mut plan,
        );
        assert_eq!(cameras[0].name, "shot_camera");
        assert_eq!(
            particles.len(),
            1,
            "expected start_active ui_home_default only: {:?}",
            particles.iter().map(|p| &p.path).collect::<Vec<_>>()
        );
        assert!(
            particles[0].path.ends_with("ui_home_button_default.vpcf"),
            "expected ui_home_button_default.vpcf, got {}",
            particles[0].path
        );
    }
}
