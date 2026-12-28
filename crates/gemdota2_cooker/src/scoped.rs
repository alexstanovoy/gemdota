//! Fast scoped pack cooking for `.drp` replays and general `(map, heroes)` packs.
use super::{
    Catalog, Cooked, Cosmetics, Install, PanoramaClosure, Plan, audio,
    closure::{
        HUD_BUFF_ICON_PATHS, ROOT_BOOT, ROOT_CORE, ROOT_DASHBOARD, ROOT_EXTRAS, ROOT_HERO_PICK,
        ROOT_SETTINGS, ROOT_TOOLTIPS, WORLD_HEALTHBAR_IMAGE_PATHS,
    },
    cues,
    fields::Fields,
    hud::{cook_keymap, cook_locale_table, cook_shop_catalog},
    install::{compiled, mount_digest},
    parallel::in_order,
    partition::{self, HeroPartitionInput, PartitionAudit, PartitionRoots, ScenePartitionInput},
    standing::{standing_units, worn_effects},
    world::{entity_lumps, read_map_overview, resolve_map_frame},
};
use crate::{
    Error, Result,
    item_faces::{ITEM_FACES, picture_path},
};
use dotaoss_proto::{AbilityId, MapId, ReplayRecord, ServerMsg};
use dotaoss_replay::reader::ReplayPlayer;
use gemdota2_anim::SequenceGraph;
use gemdota2_assets::{
    Appearance, AppearanceBinding, BootDescriptor, Codec, DefaultKeymap, FormBinding, HeroArt,
    HeroScriptMeta, IconArt, ItemFaceArt, Kind, Link, MapAssets, MatchDescriptor, MinimapArt,
    MinimapIcon, NamedParticle, NamedPath, Pack, ParticleBinding, PlacedUnit, SceneCamera,
    SceneParticleEmitter, SceneWorldEntry, ShopCatalog, SourcePanorama, Texture, Tier,
    UnitCombatMeta,
    dota_7029_constants::{
        ATTACK_ACTIVITY, SECOND_ATTACK_ACTIVITY, SELECTION_PARTICLE_PATHS, WORLD_PARTICLE_PATHS,
    },
    texture::{Class, Role},
};
use heatel::{
    Budget, Resource,
    keyvalues::{parse_ordered, text},
    kv3::Value,
    panorama::{Panel as PanoramaPanel, read_layout_in},
};
use heatel_dota::world::DotaEnvironment;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, ErrorKind},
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
                        && let Some(artifact) = neutral.artifact
                        && let Some(def) = dotaoss_core::item_def(artifact)
                    {
                        items.insert(def.key.to_owned());
                    }
                }
                for player in &view.players {
                    if let Some(stash) = player.stash() {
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

/// Largest film of a hero. The largest in the game take 8 MB.
const MAX_HERO_FILM_BYTES: u64 = 32 << 20;

/// The film of a hero, which the game keeps beside its packages. None when it has none.
fn hero_film(
    dota_dir: &Path,
    hero_name: &str,
    plan: &mut Plan,
    digest_files: &mut Vec<(String, PathBuf)>,
) -> Result<Option<Link<SourcePanorama>>> {
    let path = format!("panorama/videos/heroes/{hero_name}.webm");
    let file = dota_dir.join(&path);
    match fs::metadata(&file) {
        Ok(metadata) if metadata.len() > MAX_HERO_FILM_BYTES => {
            return Err(Error::Limit("hero film"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let bytes = fs::read(&file)?;
    gemdota2_video::Film::read(bytes.as_slice().into()).map_err(|_| Error::Invalid("hero film"))?;
    digest_files.push((path.clone(), file));
    plan.panorama_bytes(&path, bytes).map(Some)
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
            match fs::read(&path) {
                Ok(bytes) => Some(bytes),
                Err(err) if err.kind() == ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(Error::Import {
                        path: path.display().to_string(),
                        source: Box::new(err.into()),
                    });
                }
            }
        }
    };
    if let Some(bytes) = loose_overview.clone() {
        plan.set_overview(world_path, bytes);
    }
    let overview =
        read_map_overview(install, world_path, loose_overview.as_deref())?.ok_or_else(|| {
            Error::Import {
                path: world_path.to_owned(),
                source: Box::new(Error::Invalid("missing gameplay map overview")),
            }
        })?;
    let world = plan.world(world_path)?;
    let mut water_flow = None;
    let lumps = entity_lumps(install, world_path).map_err(|source| Error::Import {
        path: world_path.to_owned(),
        source: Box::new(source),
    })?;
    let env = DotaEnvironment::from_lumps(&lumps).map_err(|source| Error::Import {
        path: world_path.to_owned(),
        source: Box::new(source.into()),
    })?;
    if let Some(flow) = env
        .zones
        .iter()
        .find_map(|zone| zone.water_flow_map.as_deref())
        && install.contains_resource(flow)
    {
        water_flow = Some(plan.texture(flow, Class::World, Role::Data)?);
    }
    let world_desc = install.world(world_path).map_err(|source| Error::Import {
        path: world_path.to_owned(),
        source: Box::new(source),
    })?;
    let (frame, _) = resolve_map_frame(&env, &lumps, Some(&world_desc), Some(&overview))
        .ok_or_else(|| Error::Import {
            path: world_path.to_owned(),
            source: Box::new(Error::Invalid("missing gameplay map frame")),
        })?;
    let map_frame = Some(frame);
    let [simple, realistic] = if include_minimap {
        [&overview.simple_material, &overview.material].map(Option::as_deref)
    } else {
        [None; 2]
    };
    let mut picture = |material| schedule_minimap(install, material, plan, digest_files);
    let realistic_minimap = picture(realistic)?;
    let minimap = picture(simple)?.or(realistic_minimap);
    let map_id = match choice {
        MapChoice::Dota => dotaoss_core::DOTA_ID,
        MapChoice::Demo => dotaoss_core::DEMO_ID,
    };
    let mut placed_units = Vec::new();
    let simulated = partition::map_spawnable_unit_templates(map_id);
    catalog.worn.extend(worn_effects(&lumps, &simulated));
    for unit in standing_units(&lumps, &simulated, frame.sim_offset) {
        if unit.model.is_some() {
            placed_units.push(unit.placed.clone());
        }
        catalog.stand(&unit.placed.name, unit.model);
    }
    Ok(Some(MapAssets {
        map_id: map_id.0,
        world,
        water_flow,
        map_frame,
        minimap,
        realistic_minimap,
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
    let mut sound_maps: Vec<(u16, MapChoice)> = Vec::new();
    let record_map_roots = |roots: &mut PartitionRoots, choice: MapChoice, m: &MapAssets| {
        let target = match choice {
            MapChoice::Dota => &mut roots.map_dota,
            MapChoice::Demo => &mut roots.map_demo,
        };
        target.insert(m.world.id());
        if let Some(flow) = m.water_flow {
            target.insert(flow.id());
        }
        let minimaps = [m.minimap, m.realistic_minimap].into_iter().flatten();
        target.extend(minimaps.map(|minimap| minimap.id()));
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
            sound_maps.push((primary.map_id, options.map));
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
                sound_maps.push((demo.map_id, MapChoice::Demo));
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
    let mut hero_slug_to_id: BTreeMap<String, u16> = BTreeMap::new();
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
        hero_slug_to_id.entry(slug.clone()).or_insert(hero_id);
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
    } else {
        for def in dotaoss_core::ABILITIES {
            if !def.retired
                && def.hidden
                && def.granted_at.is_some()
                && def.duration > 0
                && !def.key.is_empty()
            {
                abilities.insert(def.key.to_owned());
            }
        }
    }

    // 3. Non-hero unit templates (creeps, towers, barracks, ancient, couriers, neutrals, summons).
    let mut unit_count = 0usize;
    let mut wearable_unit_effects: BTreeSet<(String, String)> = BTreeSet::new();
    for template in catalog.iter().filter(|t| t.hero.is_none()) {
        let Some(model_path) = template.model.as_deref() else {
            continue;
        };
        // Data-driven summon attribution BEFORE filtering: any non-core unit owned by a selected
        // hero (by template hero prefix or `models/heroes/<dir>/` / `particles/models/heroes/<dir>/`)
        // is automatically included whenever its hero is selected (for registered match templates)
        // and placed into that hero's bucket so scoped/demo/replay packs never miss hero summons.
        let pre_owner_id = (!roots.unit_groups.contains_key(&template.name))
            .then(|| {
                summon_owner_hero(
                    &template.name,
                    model_path,
                    &hero_model_dir_to_id,
                    &hero_slug_to_id,
                )
            })
            .flatten();
        let is_selected_hero_summon = pre_owner_id
            .is_some_and(|owner_id| roots.heroes.contains_key(&owner_id))
            && dotaoss_proto::UnitTemplateId::from_key(&template.name).is_some();
        let wanted = options.include_all_units
            || options.extra_templates.contains(&template.name)
            || is_selected_hero_summon;
        if !wanted {
            continue;
        }
        if !install.contains_resource(model_path)
            || !cooked_appearances.insert(template.name.clone())
        {
            continue;
        }
        let appearance = cosmetics.assemble(&install, template, &[], &mut plan)?;
        for worn in &appearance.worn_effects {
            wearable_unit_effects.insert((template.name.clone(), worn.system.path.clone()));
        }
        let portrait = appearance.portrait.as_ref();
        let effect = portrait.and_then(|portrait| portrait.effect.as_ref());
        let owner_id = pre_owner_id.or_else(|| {
            (!roots.unit_groups.contains_key(&template.name))
                .then(|| {
                    effect
                        .and_then(|e| hero_particle_subdir(&e.path))
                        .and_then(|dir| hero_model_dir_to_id.get(&dir).copied())
                })
                .flatten()
        });
        let link = plan.appearance(appearance)?;
        appearance_links.insert(template.name.clone(), link);
        roots
            .units
            .entry(template.name.clone())
            .or_default()
            .insert(link.id());
        if let Some(owner_id) = owner_id
            && let Some(hero_entry) = roots.heroes.get_mut(&owner_id)
        {
            hero_entry.summon_templates.insert(template.name.clone());
        }
        unit_count += 1;
    }
    let mut form_bindings = Vec::new();
    for form in super::forms::rows()? {
        // What heroes turn into goes with them, and what they make of others with every match.
        let folder = form.hero.map(str::to_owned);
        let owner = match folder.or_else(|| hero_model_subdir(form.model)) {
            Some(dir) => match hero_model_dir_to_id.get(&dir) {
                Some(owner) => Some(owner),
                None => continue,
            },
            None if roots.heroes.is_empty() => continue,
            None => None,
        };
        if !install.contains_resource(form.model) {
            continue;
        }
        let owner = owner.and_then(|owner| roots.heroes.get_mut(owner));
        let unit = owner.as_ref();
        let unit = unit.and_then(|owner| catalog.named(&owner.template_name));
        let looks = cosmetics.form(&install, &form, unit, &mut plan)?;
        let link = plan.appearance(looks)?;
        match owner {
            Some(owner) => owner.roots.insert(link.id()),
            None => roots.match_core.insert(link.id()),
        };
        form_bindings.push(FormBinding {
            cause: form.cause,
            name: form.name.to_owned(),
            level: form.level,
            scale: form.scale,
            lift: form.lift,
            outlasts_death: form.outlasts_death,
            shows_own_face: form.portrait.is_some(),
            appearance: link,
        });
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
    let mut cook_hero_scripts = Vec::new();
    const NPC_ABILITIES_PATH: &str = "scripts/npc/npc_abilities.txt";
    let bytes = install
        .read(NPC_ABILITIES_PATH)
        .map_err(|source| Error::Import {
            path: NPC_ABILITIES_PATH.to_owned(),
            source: Box::new(source),
        })?;
    let raw = text(&bytes).map_err(|source| Error::Import {
        path: NPC_ABILITIES_PATH.to_owned(),
        source: Box::new(source.into()),
    })?;
    let tree = parse_ordered(raw).map_err(|source| Error::Import {
        path: NPC_ABILITIES_PATH.to_owned(),
        source: Box::new(source.into()),
    })?;
    let ab_root = tree.get("DOTAAbilities").ok_or_else(|| Error::Import {
        path: NPC_ABILITIES_PATH.to_owned(),
        source: Box::new(Error::Invalid("missing DOTAAbilities root")),
    })?;
    scan_ability_kv_block(
        ab_root,
        &mut ability_texture_names,
        &mut innate_ability_keys,
    );
    for hero_name in &selected_heroes {
        let script_path = format!("scripts/npc/heroes/{hero_name}.txt");
        if !install.contains(&script_path) {
            continue;
        }
        let bytes = install.read(&script_path)?;
        let raw = text(&bytes).map_err(|source| Error::Import {
            path: script_path.clone(),
            source: Box::new(source.into()),
        })?;
        let tree = parse_ordered(raw).map_err(|source| Error::Import {
            path: script_path.clone(),
            source: Box::new(source.into()),
        })?;
        if let Some(block) = tree.get("DOTAHeroes").and_then(|v| v.get(hero_name))
            && let Some(ab_defs) = block.get("AbilityDefinitions")
        {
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
            );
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
    let mut unit_icons = MinimapArt::default();
    let mut ability_icons: Vec<IconArt> = Vec::new();
    let mut item_icons: Vec<IconArt> = Vec::new();
    let mut item_faces: Vec<ItemFaceArt> = Vec::new();
    let mut shop_catalog = ShopCatalog::default();
    let mut default_keymap = DefaultKeymap::default();
    let mut scene_worlds: Vec<SceneWorldEntry> = Vec::new();
    let mut ui_particles: Vec<NamedParticle> = Vec::new();

    if install.contains("cfg/dotakeys.lst") {
        let key_bytes = install.read("cfg/dotakeys.lst")?;
        default_keymap = cook_keymap(&key_bytes)?;
    }

    let mut panorama = None;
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
            if closure.hero_backdrops.contains(img_path) {
                let scene = ScenePartitionInput {
                    name: format!("backdrop_{img_path}"),
                    dashboard_reachable: false,
                    roots: ids.iter().copied().collect(),
                };
                roots.scenes.insert(scene.name.clone(), scene);
                continue;
            }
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

        let SceneRefs {
            maps: discovered_maps,
            particles: discovered_particles,
            started,
        } = discover_panorama_scene_refs(&install, &closure.layouts, &closure.layout_roots)?;
        /// Dota 7029 ships 38 Panorama scene VPKs; fail loudly if an install ever exceeds 64.
        const MAX_OVERLAID_SCENE_VPKS: usize = 64;
        let mut overlaid_scene_vpks = 0usize;
        for (map_name, dashboard_reachable) in discovered_maps {
            let rel_vpk = format!("maps/{map_name}.vpk");
            let vpk_file = dota_dir.join(&rel_vpk);
            if !vpk_file.is_file() {
                continue;
            }
            if overlaid_scene_vpks >= MAX_OVERLAID_SCENE_VPKS {
                return Err(Error::Limit("overlaid scene VPKs"));
            }
            install
                .push_fallback_overlay(&rel_vpk)
                .map_err(|source| Error::Import {
                    path: rel_vpk.clone(),
                    source: Box::new(source),
                })?;
            overlaid_scene_vpks += 1;
            digest_files.push((rel_vpk, vpk_file));
            let world_path = format!("maps/{map_name}/world.vwrld_c");
            if !install.contains(&world_path) {
                continue;
            }
            let world_link = plan.world(&world_path)?;
            let (cameras, particles) =
                extract_scene_world_entities(&install, &world_path, &started, &mut plan)?;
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
            if install.contains_resource(&particle_path) {
                let set = plan.particle(&particle_path, Class::Hero)?;
                roots
                    .ui_particles
                    .insert(particle_path.clone(), (dashboard_reachable, set.id()));
                ui_particles.push(NamedParticle {
                    path: particle_path,
                    set,
                });
            }
        }
        hud_layouts.clone_from(&closure.layouts);
        hud_layout_manifest.clone_from(&closure.manifest);
        panorama = Some(closure);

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
            let neutral_bytes = if install.contains("scripts/npc/neutral_items.txt") {
                install.read("scripts/npc/neutral_items.txt")?
            } else {
                Vec::new()
            };
            let ids_bytes = install.read("scripts/npc/npc_ability_ids.txt")?;
            shop_catalog =
                cook_shop_catalog(&shops_bytes, &items_bytes, &neutral_bytes, &ids_bytes)?;
        }

        // Primary minimap overview texture resolved during `cook_map` above,
        // plus stock minimap icon sprites (`materials/vgui/hud/minimap_*`).
        minimap = maps
            .iter()
            .find(|m| m.map_id == primary_map_id)
            .and_then(|m| m.minimap);
        minimap_art = schedule_sheet(&install, "materials/vgui/hud/minimap_sheet.vmat", &mut plan)?;
        let camera = compiled("materials/vgui/hud/minimap_camerabounds.vmat");
        if install.contains(&camera)
            && let Some(colour) = material_colour(&install, &camera)?
        {
            let camera = plan.texture(&colour, Class::Interface, Role::Colour)?;
            roots.hud_icons.insert(camera.id());
            minimap_art.camera = Some(camera);
        }
        let faces = "materials/vgui/hud/minimap_hero_sheet.vmat";
        unit_icons = schedule_sheet(&install, faces, &mut plan)?;
        unit_icons.icons = unit_faces(&unit_icons.icons, catalog.iter());
        // What stands beside its hero in the list of bodies has a picture of its own.
        let has_row = |unit: &&super::catalog::UnitTemplate| {
            unit.hero.is_none() && unit.considered_hero && unit.has_inventory
        };
        for unit in catalog.iter().filter(has_row) {
            let name = gemdota2_assets::unit_picture_name(&unit.name);
            let picture = format!("panorama/images/heroes/{name}_png.vtex_c");
            if install.contains(&picture) {
                let picture = plan.texture(&picture, Class::Interface, Role::Colour)?;
                roots.hud_icons.insert(picture.id());
            }
        }
        let sheets = [&minimap_art, &unit_icons].map(|art| art.sheet);
        for sheet in sheets.into_iter().flatten() {
            roots.hud_icons.insert(sheet.id());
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
            let is_selected = selected_heroes.iter().any(|s| s == hero_name);
            let film = if is_selected {
                hero_film(dota_dir, hero_name, &mut plan, &mut digest_files)?
            } else {
                None
            };
            if let Some(film) = film {
                let name = format!("film_{hero_name}");
                let scene = ScenePartitionInput {
                    name: name.clone(),
                    dashboard_reachable: false,
                    roots: BTreeSet::from([film.id()]),
                };
                roots.scenes.insert(name, scene);
            }
            let loadout = if is_selected {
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
                || film.is_some()
                || loadout.is_some()
            {
                hero_art_map.insert(
                    hero_id.0,
                    HeroArt {
                        hero_id: hero_id.0,
                        portrait,
                        selection_portrait,
                        minimap_icon,
                        film,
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
        for key in selected_heroes.iter().flat_map(|hero| empty_slots(hero)) {
            let icon = gemdota2_assets::ability_icon_path(key);
            if install.contains(&icon) {
                let link = plan.texture(&icon, Class::Interface, Role::Colour)?;
                roots.hud_icons.insert(link.id());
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
        for &(item, face, picture) in ITEM_FACES {
            let Some(id) = dotaoss_core::item_by_key(item).filter(|_| item_keys.contains(item))
            else {
                continue;
            };
            let texture = plan.texture(&picture_path(picture), Class::Interface, Role::Colour)?;
            roots.hud_icons.insert(texture.id());
            item_faces.push(ItemFaceArt {
                id: id.0,
                face,
                texture,
            });
        }
        item_faces.sort_by_key(|art| (art.id, art.face));
    }

    // 5. Particles & 6. Audio for participating heroes & abilities.
    let mut ability_particles: Vec<ParticleBinding> = Vec::new();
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
    let mut pings = Vec::new();
    if options.include_particles {
        let mut owners: BTreeMap<&str, u16> = BTreeMap::new();
        for (hero, kit) in &hero_abilities {
            let hero = hero_name_to_id.get(hero).copied();
            let kit = kit.iter().map(String::as_str);
            owners.extend(kit.filter_map(|ability| Some((ability, hero?))));
        }
        let mut creeps: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for neutral in &dotaoss_core::NEUTRALS {
            for ability in neutral.abilities {
                let creeps = creeps.entry(ability.entry().def.key).or_default();
                creeps.push(neutral.unit);
            }
        }
        ability_particles = cook_effect_cues(
            &install,
            &abilities,
            &catalog.worn,
            &wearable_unit_effects,
            &mut plan,
        )?;
        particle_count += ability_particles.len();
        for binding in &ability_particles {
            let (of, set) = (binding.ability.as_str(), binding.set.id());
            let creeps = creeps.get(of).into_iter().flatten();
            let creeps = creeps.filter(|unit| roots.unit_groups.contains_key(**unit));
            let creeps: Vec<&&str> = creeps.collect();
            let hero = owners.get(of);
            if let Some(entry) = hero.and_then(|hero| roots.heroes.get_mut(hero)) {
                entry.roots.insert(set);
            } else if dotaoss_core::item_by_key(of).is_some() {
                roots.items.entry(of.to_owned()).or_default().insert(set);
            } else if creeps.is_empty() {
                roots.match_core.insert(set);
            } else {
                for unit in creeps {
                    roots.own(None, unit, set);
                }
            }
        }
        pings = super::pings::looks(&install)?;
        let shown = SELECTION_PARTICLE_PATHS.into_iter();
        let shown = shown.chain(WORLD_PARTICLE_PATHS);
        let marks: BTreeSet<&str> = pings.iter().map(|ping| &*ping.system).collect();
        for raw_path in shown.chain(marks) {
            let norm = normalize_asset_path(raw_path);
            if install.contains_resource(&norm) {
                let set = plan.distant_particle(&norm, Class::Hero)?;
                roots.match_core.insert(set.id());
                selection_particles.push(NamedParticle {
                    path: compiled(&norm),
                    set,
                });
                particle_count += 1;
            }
        }
    }

    let cooked_models: BTreeMap<String, String> = catalog
        .iter()
        .filter(|template| cooked_appearances.contains(&template.name))
        .filter_map(|template| Some((template.name.clone(), template.model.clone()?)))
        .collect();
    let distinct_models: BTreeSet<String> = cooked_models
        .values()
        .map(|model| normalize_asset_path(model))
        .collect();
    let distinct_models: Vec<String> = distinct_models.into_iter().collect();
    let model_facts = in_order(distinct_models, |model| {
        let facts = ModelFacts {
            geometry: extract_model_combat_geom(&install, &model)?,
            attack_particles: if options.include_particles {
                attack_animation_particles(&install, &model)?
            } else {
                BTreeSet::new()
            },
        };
        Ok((model, facts))
    })?;
    let model_facts: BTreeMap<String, ModelFacts> = model_facts.into_iter().collect();
    let orb_projectiles: BTreeMap<String, String> = cues::rows()?
        .into_iter()
        .filter(|row| row.cue.on == gemdota2_assets::Trigger::Orb)
        .map(|row| (row.cue.subject, row.system))
        .collect();
    let mut unit_combat_meta: Vec<UnitCombatMeta> = Vec::new();
    for template in catalog.iter() {
        let facts = cooked_models
            .get(&template.name)
            .and_then(|model| model_facts.get(&normalize_asset_path(model)));
        if options.include_particles && cooked_appearances.contains(&template.name) {
            let mut particles = facts
                .map(|facts| facts.attack_particles.clone())
                .unwrap_or_default();
            particles.extend(template.windup_particles.iter().cloned());
            for path in particles {
                let path = normalize_asset_path(&path);
                if install.contains_resource(&path) {
                    let set = plan.distant_particle(&path, Class::Hero)?;
                    let hero = hero_name_to_id.get(&template.name).copied();
                    roots.own(hero, &template.name, set.id());
                    particle_count += 1;
                }
            }
        }
        let mut projectile_path = None;
        let mut projectile_set = None;
        let innate_orb = template.hero.is_none().then(|| {
            template
                .innate_abilities
                .iter()
                .find_map(|ab| orb_projectiles.get(ab).map(String::as_str))
        });
        let raw_proj = innate_orb
            .flatten()
            .or(template.projectile_model.as_deref());
        if options.include_particles
            && cooked_appearances.contains(&template.name)
            && let Some(raw_proj) = raw_proj
        {
            let norm = normalize_asset_path(raw_proj);
            if install.contains_resource(&norm) {
                let link = plan.distant_particle(&norm, Class::Hero)?;
                let hero = hero_name_to_id.get(&template.name).copied();
                roots.own(hero, &template.name, link.id());
                projectile_path = Some(compiled(&norm));
                projectile_set = Some(link);
                particle_count += 1;
            }
        }
        let geom = facts.map(|facts| facts.geometry).unwrap_or_default();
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
        let model_diagonal = geom.diagonal.map(|diagonal| diagonal.round() as i16);
        if template.health_bar_offset.is_some()
            || template.ring_radius.is_some()
            || template.minimap_icon.is_some()
            || template.level.is_some()
            || template.considered_hero
            || template.selection_group.is_some()
            || template.stays_out_of_selection
            || attack_attach_z.is_some()
            || hitloc_z.is_some()
            || bounds_height.is_some()
            || bounds_radius.is_some()
            || template.projectile_collision_size.is_some()
            || !template.windup_particles.is_empty()
            || !template.objective_poses.is_empty()
            || projectile_set.is_some()
        {
            unit_combat_meta.push(UnitCombatMeta {
                name: template.name.clone(),
                health_bar_offset: template.health_bar_offset,
                ring_radius: template.ring_radius,
                minimap_icon: template.minimap_icon.clone(),
                minimap_icon_size: template.minimap_icon_size,
                level: template.level,
                considered_hero: template.considered_hero,
                has_inventory: template.has_inventory,
                selection_group: template.selection_group.clone(),
                stays_out_of_selection: template.stays_out_of_selection,
                attack_attach_z,
                hitloc_z,
                bounds_height,
                bounds_radius,
                model_diagonal,
                projectile_collision_size: template.projectile_collision_size,
                windup_particles: template.windup_particles.clone(),
                objective_poses: template.objective_poses.clone(),
                projectile_path,
                projectile_set,
            });
        }
    }
    unit_combat_meta.sort_by(|a, b| a.name.cmp(&b.name));
    unit_combat_meta.dedup_by(|a, b| a.name == b.name);

    if options.include_audio
        && let Some(cooked) = audio::cook(
            &install,
            audio::Input {
                hero_scripts: &cook_hero_scripts,
                heroes: &selected_heroes,
                hero_abilities: &hero_abilities,
                abilities: &abilities,
                models: &cooked_models,
                maps: &sound_maps,
                panorama: panorama.as_ref(),
            },
            &mut plan,
        )?
    {
        sound_bank = Some(cooked.bank);
        sound_count = cooked.sounds;
        roots.boot.insert(cooked.bank.id());
        roots.audio = cooked.themes;
        for (hero, clips) in cooked.hero_clips {
            let theme = hero_name_to_id
                .get(&hero)
                .and_then(|id| roots.heroes.get(id))
                .map(|entry| format!("hero_{}", entry.slug))
                .unwrap_or_else(|| audio::Theme::Hero.name().to_owned());
            roots.audio.entry(theme).or_default().extend(clips);
        }
    }

    let cursors = match options.include_hud {
        true => super::cursors::cook_cursors(&options.dota_dir)?,
        false => Vec::new(),
    };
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
        cursors,
    };
    let hero_demo = if options.include_hud {
        super::hero_demo::cook_hero_demo_addon(&install, &mut plan, &mut roots.match_core)?
    } else {
        None
    };

    let match_descriptor = MatchDescriptor {
        minimap,
        minimap_art,
        unit_icons,
        ability_icons,
        item_icons,
        item_faces,
        shop_catalog,
        ability_particles,
        unit_combat_meta,
        selection_particles,
        forms: form_bindings,
        pings,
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
    let rest = norm
        .strip_prefix("models/heroes/")
        .or_else(|| norm.strip_prefix("particles/models/heroes/"))?;
    let (dir, _) = rest.split_once('/')?;
    (!dir.is_empty()).then(|| dir.to_owned())
}

/// Attribute a non-hero unit template to its owning hero by:
/// 1. Explicit hero prefix in the template name (`npc_dota_<hero>_*` or `npc_dota_unit_<hero>_*`),
///    choosing the longest match on an exact or `'_'` boundary across hero slugs and model dirs,
/// 2. The hero directory of its model path (`models/heroes/<dir>/` or `particles/models/heroes/<dir>/`).
fn summon_owner_hero(
    template_name: &str,
    model_path: &str,
    hero_model_dir_to_id: &BTreeMap<String, u16>,
    hero_slug_to_id: &BTreeMap<String, u16>,
) -> Option<u16> {
    let lower = template_name.to_ascii_lowercase();
    let rest = lower
        .split_once("_dota_")
        .map_or(lower.as_str(), |(_, tail)| {
            tail.strip_prefix("unit_").unwrap_or(tail)
        });
    let mut best: Option<(usize, u16)> = None;
    for (key, &hero_id) in hero_slug_to_id.iter().chain(hero_model_dir_to_id.iter()) {
        let matches_prefix = rest == key.as_str()
            || rest
                .strip_prefix(key.as_str())
                .is_some_and(|tail| tail.starts_with('_'));
        if matches_prefix && best.is_none_or(|(len, _)| key.len() > len) {
            best = Some((key.len(), hero_id));
        }
    }
    if let Some((_, hero_id)) = best {
        return Some(hero_id);
    }
    hero_model_subdir(model_path).and_then(|dir| hero_model_dir_to_id.get(&dir).copied())
}

/// The hero whose folder a particle system is in: `hero_<dir>` among those of the heroes.
fn hero_particle_subdir(particle_path: &str) -> Option<String> {
    let path = normalize_asset_path(particle_path);
    let mut folders = path.split('/').skip_while(|folder| *folder != "heroes");
    let dir = folders.nth(1)?.strip_prefix("hero_")?;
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

/// The stock icons of a sheet, and where `mod_textures.txt` finds each of them on it.
fn schedule_sheet(install: &Install, sheet: &str, plan: &mut Plan) -> Result<MinimapArt> {
    let (material, regions) = (compiled(sheet), "scripts/mod_textures.txt");
    if !install.contains(&material) || !install.contains(regions) {
        return Ok(MinimapArt::default());
    }
    let Some(colour) = material_colour(install, &material)? else {
        return Ok(MinimapArt::default());
    };
    Ok(MinimapArt {
        sheet: Some(plan.texture(&colour, Class::Interface, Role::Colour)?),
        icons: super::hud::sheet_icons(&install.read(regions)?, sheet)?,
        camera: None,
    })
}

/// The icon of each unit whose class has one among those of the heroes, by the name of the unit.
fn unit_faces<'a>(
    icons: &[MinimapIcon],
    units: impl Iterator<Item = &'a super::catalog::UnitTemplate>,
) -> Vec<MinimapIcon> {
    let face = |unit: &super::catalog::UnitTemplate| {
        let class = unit.base_class.as_ref().filter(|_| unit.considered_hero)?;
        let name = format!("minimap_heroicon_{class}");
        let icon = icons.iter().find(|icon| icon.name == name)?;
        Some(MinimapIcon {
            name: unit.name.clone(),
            region: icon.region,
        })
    };
    units.filter_map(face).collect()
}

/// The texture with the colours of a compiled material.
fn material_colour(install: &Install, material: &str) -> Result<Option<String>> {
    let bytes = install.read(material)?;
    let resource = Resource::parse(&bytes)?;
    let read = heatel::material::Source2Material::read(&resource, &mut Budget::new(1 << 20))?;
    let colour = read.texture("g_tColor").map(str::to_owned);
    Ok(colour.filter(|colour| install.contains_resource(colour)))
}

fn schedule_minimap(
    install: &Install,
    material: Option<&str>,
    plan: &mut Plan,
    digest_files: &mut Vec<(String, PathBuf)>,
) -> Result<Option<Link<Texture>>> {
    let material = material.map(compiled);
    let Some(material) = material.filter(|material| install.contains(material)) else {
        return Ok(None);
    };
    let Some(colour) = material_colour(install, &material)? else {
        return Ok(None);
    };
    let picture = compiled(&colour);
    if let Some(loose) = install.loose_file(&picture) {
        digest_files.push((format!("loose/{picture}"), loose));
    }
    plan.texture(&colour, Class::Interface, Role::Colour)
        .map(Some)
}

/// Cooks the systems that `abilities`, items and modifiers start and those that units of the map
/// have `worn` by name, as far as the install has them.
fn cook_effect_cues(
    install: &Install,
    abilities: &BTreeSet<String>,
    worn: &BTreeSet<(String, String)>,
    wearable_unit_effects: &BTreeSet<(String, String)>,
    plan: &mut Plan,
) -> Result<Vec<ParticleBinding>> {
    let mut bindings = Vec::new();
    let table_rows = cues::rows()?;
    cues::check_no_wearable_duplicates(&table_rows, wearable_unit_effects)?;
    let worn = worn
        .iter()
        .map(|(unit, system)| cues::worn_by_unit(unit, system));
    for cues::Row {
        ability,
        system,
        cue,
    } in table_rows.into_iter().chain(worn)
    {
        let everybodys = AbilityId::from_key(&ability).is_none();
        if (everybodys || abilities.contains(&ability)) && install.contains_resource(&system) {
            crate::particle::check_velocity(install, &system, &cue)?;
            crate::particle::check_path_points(install, &system, &cue)?;
            bindings.push(ParticleBinding {
                ability,
                path: compiled(&system),
                set: plan.distant_particle(&system, Class::Hero)?,
                cue,
            });
        }
    }
    Ok(bindings)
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

/// The abilities that a hero has in its slots only until a match puts others there.
fn empty_slots(hero: &str) -> impl Iterator<Item = &'static str> {
    let hero = dotaoss_core::hero_by_key(hero).and_then(dotaoss_core::hero_data);
    let abilities = hero.map_or(&[][..], |hero| hero.abilities).iter().copied();
    abilities.filter(|key| dotaoss_proto::AbilityId::from_key(key).is_none())
}

fn normalize_asset_path(raw: &str) -> String {
    raw.replace('\\', "/").to_ascii_lowercase()
}

fn scan_ability_kv_block(
    block: &heatel::keyvalues::Kv,
    texture_names: &mut BTreeMap<String, String>,
    innate_keys: &mut BTreeSet<String>,
) {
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
    }
}

fn resolve_ability_icon_path(
    install: &Install,
    ab_key: &str,
    texture_override: Option<&str>,
    is_innate: bool,
) -> Option<String> {
    const INNATE_ICON: &str = "panorama/images/hud/facets/innate_icon_png.vtex_c";
    if let Some(tex) = texture_override {
        let candidate = gemdota2_assets::ability_icon_path(tex);
        if install.contains(&candidate) {
            return Some(candidate);
        }
    }
    let direct = gemdota2_assets::ability_icon_path(ab_key);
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

/// What layouts show in panels of their own, and whether the dashboard does.
struct SceneRefs {
    maps: BTreeMap<String, bool>,
    particles: BTreeMap<String, bool>,
    /// Entities of scenes that a handler of a layout starts.
    started: BTreeSet<String>,
}

/// The handlers in which the interface heeds what they tell the entities of a scene.
const SCENE_HANDLERS: [&str; 2] = ["onselect", "ondeselect"];

/// The entities that a handler such as `DOTAGlobalSceneFireEntityInput( HomeButtonMap,
/// ui_home_embers, start, 1 )` starts.
fn started_entities(handler: &str) -> impl Iterator<Item = String> {
    let calls = handler.split("DOTAGlobalSceneFireEntityInput(").skip(1);
    calls.filter_map(|call| {
        let mut arguments = call.split(')').next()?.split(',');
        let entity = arguments.nth(1)?;
        let input = arguments.next()?;
        let [entity, input] = [entity, input].map(|text| text.trim().trim_matches('\''));
        input
            .eq_ignore_ascii_case("start")
            .then(|| entity.to_owned())
    })
}

fn discover_panorama_scene_refs(
    install: &Install,
    layouts: &[String],
    layout_roots: &BTreeMap<String, u8>,
) -> Result<SceneRefs> {
    let mut maps: BTreeMap<String, bool> = BTreeMap::new();
    let mut particles: BTreeMap<String, bool> = BTreeMap::new();
    let mut started = BTreeSet::new();
    for layout_path in layouts {
        let dash = (layout_roots.get(layout_path).copied().unwrap_or(0) & ROOT_DASHBOARD) != 0;
        let bytes = install.read(layout_path)?;
        let mut budget = Budget::named("scene_refs");
        let layout = read_layout_in(&bytes, &mut budget).map_err(|source| Error::Import {
            path: layout_path.clone(),
            source: Box::new(source.into()),
        })?;
        let mut stack: Vec<&PanoramaPanel> = Vec::new();
        if let Some(root) = &layout.root {
            stack.push(root);
        }
        for snippet in &layout.snippets {
            stack.push(&snippet.panel);
        }
        while let Some(panel) = stack.pop() {
            let handlers = panel.attributes.iter().filter(|attr| {
                let mut known = SCENE_HANDLERS.iter();
                known.any(|name| attr.name.eq_ignore_ascii_case(name))
            });
            started.extend(handlers.flat_map(|attr| started_entities(&attr.value)));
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
    Ok(SceneRefs {
        maps,
        particles,
        started,
    })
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

/// The cameras of a scene and the emitters that play in it, from the start or once a handler starts
/// them. Others would only take room.
fn extract_scene_world_entities(
    install: &Install,
    world_path: &str,
    started: &BTreeSet<String>,
    plan: &mut Plan,
) -> Result<(Vec<SceneCamera>, Vec<SceneParticleEmitter>)> {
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
    let lumps = install
        .entities_with_keys(world_path, &keys)
        .map_err(|source| Error::Import {
            path: world_path.to_owned(),
            source: Box::new(source),
        })?;
    /// Stock Dota Panorama scenes hold a handful of cameras; cap at 256 to bound descriptors.
    const MAX_SCENE_CAMERAS: usize = 256;
    /// Panorama scene camera targetnames are short identifiers; cap at 128 bytes.
    const MAX_SCENE_CAMERA_NAME: usize = 128;
    /// Stock Dota Panorama scenes hold at most a few dozen emitters; cap at 1,024.
    const MAX_SCENE_EMITTERS: usize = 1024;
    for lump in lumps {
        for entity in lump.entities {
            let Some(classname) = entity.text("classname") else {
                continue;
            };
            if classname == "point_camera" {
                let origin = parse_entity_vec3(&entity, "origin").ok_or_else(|| Error::Import {
                    path: world_path.to_owned(),
                    source: Box::new(Error::Invalid("point_camera missing or invalid origin")),
                })?;
                let angles = if entity.get("angles").is_some() {
                    parse_entity_vec3(&entity, "angles").ok_or_else(|| Error::Import {
                        path: world_path.to_owned(),
                        source: Box::new(Error::Invalid("point_camera invalid angles")),
                    })?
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
                if cameras.len() >= MAX_SCENE_CAMERAS {
                    return Err(Error::Limit("scene cameras"));
                }
                if name.len() > MAX_SCENE_CAMERA_NAME {
                    return Err(Error::Limit("scene camera name"));
                }
                cameras.push(SceneCamera {
                    name,
                    origin,
                    angles,
                    fov,
                    near,
                    far,
                    use_screen_aspect,
                });
            } else if classname == "info_particle_system" {
                let name = entity.text("targetname").unwrap_or_default();
                let name = normalize_entity_targetname(name).to_owned();
                let active = parse_entity_bool(&entity, &["start_active"]).unwrap_or(true);
                if (active || started.contains(&name))
                    && let Some(effect_raw) = entity.text("effect_name")
                    && let Some(effect_path) =
                        gemdota2_assets::descriptor::normalize_ui_particle_path(effect_raw)
                    && install.contains_resource(&effect_path)
                {
                    if particles.len() >= MAX_SCENE_EMITTERS {
                        return Err(Error::Limit("scene particle emitters"));
                    }
                    let origin =
                        parse_entity_vec3(&entity, "origin").ok_or_else(|| Error::Import {
                            path: world_path.to_owned(),
                            source: Box::new(Error::Invalid(
                                "info_particle_system missing or invalid origin",
                            )),
                        })?;
                    let set = plan.particle(&effect_path, Class::Hero)?;
                    particles.push(SceneParticleEmitter {
                        path: effect_path,
                        set,
                        origin,
                        name,
                        active,
                    });
                }
            }
        }
    }
    Ok((cameras, particles))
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

/// What a cook reads from the model of a unit besides the model itself.
struct ModelFacts {
    geometry: ModelCombatGeom,
    /// The particles that its attack animations start.
    attack_particles: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default)]
struct ModelCombatGeom {
    attack_attach_z: Option<f32>,
    hitloc_z: Option<f32>,
    bounds_height: Option<f32>,
    bounds_radius: Option<f32>,
    diagonal: Option<f32>,
}

fn rig_attachment_z(rig: &heatel::model::ModelRig, name: &str) -> Option<f32> {
    use super::math::{fadd, fmul, rotate};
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
        let rot = rotate(bone.rotation, scaled);
        pos = [
            fadd(f64::from(rot[0]), f64::from(bone.position[0])) as f32,
            fadd(f64::from(rot[1]), f64::from(bone.position[1])) as f32,
            fadd(f64::from(rot[2]), f64::from(bone.position[2])) as f32,
        ];
        cursor = bone.parent;
    }
    (pos[2].is_finite() && pos[2] > 0.0).then_some(pos[2])
}

fn extract_model_combat_geom(install: &Install, raw_model_path: &str) -> Result<ModelCombatGeom> {
    let path = compiled(raw_model_path);
    let bytes = install.read(&path).map_err(|source| Error::Import {
        path: path.clone(),
        source: Box::new(source),
    })?;
    let resource = Resource::parse(&bytes).map_err(|source| Error::Import {
        path: path.clone(),
        source: Box::new(source.into()),
    })?;
    let rig = heatel::model::ModelRig::read(&resource).map_err(|source| Error::Import {
        path: path.clone(),
        source: Box::new(source.into()),
    })?;
    let mut out = ModelCombatGeom {
        attack_attach_z: rig_attachment_z(&rig, "attach_attack1")
            .or_else(|| rig_attachment_z(&rig, "attach_attack2")),
        hitloc_z: rig_attachment_z(&rig, "attach_hitloc"),
        ..ModelCombatGeom::default()
    };
    if let Some([min, max]) =
        heatel::model::Model::hitbox_bounds(&resource).map_err(|source| Error::Import {
            path: path.clone(),
            source: Box::new(source.into()),
        })?
    {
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
    out.diagonal = model_diagonal(&resource).map_err(|source| Error::Import {
        path,
        source: Box::new(source),
    })?;
    Ok(out)
}

/// How far apart the corners of the box around all the meshes of a model are.
fn model_diagonal(resource: &Resource<'_>) -> Result<Option<f32>> {
    use super::math::{fadd, fmul, fsub};
    /// No stock model holds a tenth of it beside its vertices.
    const MOST_BYTES: usize = 64 << 20;
    let mut budget = heatel::Budget::with_limit("the boxes of meshes", MOST_BYTES);
    let blocks = resource.kv3_blocks_in(b"MDAT", &mut budget);
    let mut corners: Option<[[f32; 3]; 2]> = None;
    for mesh in blocks {
        let mesh = mesh?;
        let objects = mesh.root.get("m_sceneObjects").and_then(Value::as_array);
        for object in objects.unwrap_or_default() {
            let corner = |key| object.get(key).and_then(Value::f32_array::<3>);
            let (Some(least), Some(most)) = (corner("m_vMinBounds"), corner("m_vMaxBounds")) else {
                return Err(Error::Invalid("scene object missing bounds"));
            };
            let [low, high] = corners.unwrap_or([least, most]);
            corners = Some([
                std::array::from_fn(|axis| low[axis].min(least[axis])),
                std::array::from_fn(|axis| high[axis].max(most[axis])),
            ]);
        }
    }
    let Some([low, high]) = corners else {
        return Ok(None);
    };
    let sides = low.iter().zip(high);
    let squares = sides.map(|(low, high)| fsub(f64::from(high), f64::from(*low)));
    let squares = squares.map(|side| fmul(side, side));
    let diagonal = libm::sqrt(squares.fold(0.0, fadd)) as f32;
    Ok((diagonal.is_finite() && diagonal >= 1.0).then_some(diagonal))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_particle_system_belongs_to_the_hero_whose_folder_it_is_in() {
        let owner = |path| hero_particle_subdir(path);
        assert_eq!(
            owner("particles/u/heroes/hero_x_y/z.vpcf"),
            Some("x_y".into())
        );
        for of_nobody in [
            "particles/u/heroes/hero_/z.vpcf",
            "particles/u/heroes/z.vpcf",
            "particles/hero_x_y/z.vpcf",
            "",
        ] {
            assert_eq!(owner(of_nobody), None, "{of_nobody}");
        }
    }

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
            &BTreeSet::new(),
            &mut plan,
        )
        .expect("extract home_button scene entities");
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
        let loose = gemdota2_scratch::Scratch::new("broken_model");
        std::fs::create_dir_all(loose.join("models")).expect("make a directory");
        std::fs::write(loose.join("models/broken.vmdl_c"), b"no model").expect("write a file");
        let install = Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"))
            .and_then(|install| install.overlay_dir(loose.path()))
            .expect("open install");
        let started = attack_animation_particles(&install, "models/broken.vmdl");
        let error = started.expect_err("it is no model").to_string();
        assert!(error.contains("models/broken.vmdl"), "{error}");

        let geom = extract_model_combat_geom(&install, "models/broken.vmdl");
        let geom_err = geom.expect_err("broken model combat geom").to_string();
        assert!(geom_err.contains("models/broken.vmdl"), "{geom_err}");

        std::fs::create_dir_all(loose.join("resource/overviews")).expect("make overviews dir");
        std::fs::write(loose.join("resource/overviews/dota.txt"), b"not { valid kv")
            .expect("write broken overview");
        let overview = read_map_overview(&install, "maps/dota/world.vwrld_c", None);
        let overview_err = overview.expect_err("broken overview").to_string();
        assert!(
            overview_err.contains("resource/overviews/dota.txt"),
            "{overview_err}"
        );

        std::fs::create_dir_all(loose.join("scripts/npc")).expect("make scripts dir");
        std::fs::write(loose.join("scripts/npc/portraits.txt"), b"\"Broken\" {")
            .expect("write broken portraits");
        let portraits_err = Cosmetics::read(&install)
            .err()
            .expect("broken portraits.txt must fail loudly")
            .to_string();
        assert!(
            portraits_err.contains("scripts/npc/portraits.txt"),
            "{portraits_err}"
        );

        std::fs::create_dir_all(loose.join("panorama/layout")).expect("make layout dir");
        std::fs::write(loose.join("panorama/layout/broken.vxml_c"), b"not vxml")
            .expect("write broken layout");
        let layouts = vec!["panorama/layout/broken.vxml_c".to_owned()];
        let layout_err = discover_panorama_scene_refs(&install, &layouts, &BTreeMap::new())
            .err()
            .expect("broken panorama layout must fail loudly")
            .to_string();
        assert!(
            layout_err.contains("panorama/layout/broken.vxml_c"),
            "{layout_err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cook_pack_fails_loudly_naming_corrupted_input_files() {
        use std::os::unix::fs::symlink;

        let real_dota = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let real_game = real_dota.parent().expect("game dir");
        let real_core = real_game.join("core");
        let real_demo_maps = real_game.join("dota_addons/hero_demo/maps");

        let base_install = Install::open(&real_dota).expect("open real install");
        let base_catalog = Catalog::read(&base_install).expect("read catalog");
        let sample_hero = base_catalog
            .iter()
            .find(|tpl| tpl.hero.is_some() && tpl.model.is_some())
            .expect("installed hero with model");
        let sample_hero_name = sample_hero.name.clone();
        let sample_hero_model = sample_hero.model.clone().expect("hero model");
        let sample_hero_model_compiled = compiled(&sample_hero_model);

        let run_corrupt_cook = |tag: &str, rel_path: &str, bytes: &[u8], include_world: bool| {
            let scratch = gemdota2_scratch::Scratch::new(tag);
            symlink(&real_dota, scratch.join("dota")).expect("symlink dota");
            if real_core.is_dir() {
                symlink(&real_core, scratch.join("core")).expect("symlink core");
            }
            let demo_root = scratch.join("dota_addons/hero_demo");
            fs::create_dir_all(&demo_root).expect("create hero_demo");
            symlink(&real_demo_maps, demo_root.join("maps")).expect("symlink hero_demo maps");
            let target = demo_root.join(rel_path);
            fs::create_dir_all(target.parent().expect("parent")).expect("create parent");
            fs::write(&target, bytes).expect("write corrupted file");

            let mut opts = CookOptions::for_map(
                scratch.join("dota"),
                MapChoice::Demo,
                HeroSelection::List(vec![sample_hero_name.clone()]),
            );
            opts.include_world = include_world;
            opts.include_hud = false;
            opts.include_audio = false;
            opts.include_particles = false;
            opts.include_all_units = false;
            opts.skip_mips = 2;

            cook_pack(&opts)
                .err()
                .expect("cook_pack must fail on corrupted file")
                .to_string()
        };

        let portraits_err = run_corrupt_cook(
            "corrupt_pack_portraits",
            "scripts/npc/portraits.txt",
            b"\"Broken\" {",
            false,
        );
        assert!(
            portraits_err.contains("scripts/npc/portraits.txt"),
            "expected error naming portraits.txt, got: {portraits_err}"
        );

        let overview_err = run_corrupt_cook(
            "corrupt_pack_overview",
            "resource/overviews/hero_demo_main.txt",
            b"not { valid kv",
            true,
        );
        assert!(
            overview_err.contains("hero_demo_main.txt"),
            "expected error naming hero_demo_main.txt, got: {overview_err}"
        );

        let model_err = run_corrupt_cook(
            "corrupt_pack_model",
            &sample_hero_model_compiled,
            b"corrupt vmdl",
            false,
        );
        assert!(
            model_err.contains(&sample_hero_model),
            "expected error naming {sample_hero_model}, got: {model_err}"
        );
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
        let tab = "DOTAGlobalSceneFireEntityInput( HomeButtonMap, ui_home_embers, start, 1 )";
        let started = started_entities(tab).collect();
        let (cameras, particles) = extract_scene_world_entities(
            &install,
            "maps/scenes/home_button/world.vwrld_c",
            &started,
            &mut plan,
        )
        .expect("extract home_button scene entities with started set");
        assert_eq!(cameras[0].name, "shot_camera");
        // The logo has `start_active 0` and is started by the handler of the tab it is on.
        let known = particles.iter().map(|emitter| {
            let path = emitter.path.as_str();
            (path, emitter.name.as_str(), emitter.active)
        });
        assert_eq!(
            known.collect::<Vec<_>>(),
            [
                (
                    "particles/ui/ui_home_button_logo.vpcf",
                    "ui_home_embers",
                    false
                ),
                (
                    "particles/ui/ui_home_button_default.vpcf",
                    "ui_home_default",
                    true
                ),
            ]
        );
    }
    #[test]
    fn autocasting_scene_extracts_camera_and_active_square_emitter() {
        let dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let core_dir = dir.parent().expect("dota parent").join("core");
        let mut install = Install::open(&dir)
            .expect("open install")
            .with_core(&core_dir)
            .expect("open core");
        let closure = PanoramaClosure::walk(&install).expect("walk panorama closure");
        let refs = discover_panorama_scene_refs(&install, &closure.layouts, &closure.layout_roots)
            .expect("discover panorama scene refs");
        assert!(
            refs.maps.contains_key("scenes/hud/autocasting"),
            "Panorama scene discovery must find scenes/hud/autocasting"
        );
        install
            .push_fallback_overlay("maps/scenes/hud/autocasting.vpk")
            .expect("push autocasting overlay");
        let mut plan = Plan::new(Tier::Bc, 0);
        let (cameras, particles) = extract_scene_world_entities(
            &install,
            "maps/scenes/hud/autocasting/world.vwrld_c",
            &BTreeSet::new(),
            &mut plan,
        )
        .expect("extract autocasting scene entities");
        assert!(
            cameras.iter().any(|c| c.name == "camera_1"),
            "expected camera_1 in scenes/hud/autocasting"
        );
        assert!(
            particles
                .iter()
                .any(|p| p.path == "particles/ui/hud/autocasting_square.vpcf" && p.active),
            "expected active autocasting_square emitter"
        );
    }
}
