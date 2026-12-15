//! Fast scoped pack cooking for `.drp` replays and general `(map, heroes)` packs.
use super::{
    Catalog, Cooked, Cosmetics, Install, PanoramaClosure, Plan,
    fields::Fields,
    hud::{MapOverview, cook_ability_specials_and_fx, cook_keymap, cook_shop_catalog},
    install::{compiled, mount_digest},
    world::{read_map_overview, resolve_map_frame},
};
use crate::{
    AbilitySpecials, Appearance, AppearanceBinding, DefaultKeymap, Descriptor, Error, HeroArt,
    HudArt, IconArt, Kind, Link, NamedParticle, NamedPath, Pack, ParticleBinding, Result,
    SceneCamera, SceneParticleEmitter, SceneWorldEntry, ShopCatalog, Texture, Tier,
    texture::{Class, Role},
};
use dotaoss_proto::{AbilityId, MapId, ReplayRecord, ServerMsg};
use dotaoss_replay::reader::ReplayPlayer;
use heatel::{
    Budget, Resource,
    keyvalues::{parse_ordered, text},
    kv3::Value,
    panorama::{Panel as PanoramaPanel, read_layout_in},
};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    pub skip_mips: u8,
    pub map: MapChoice,
    pub heroes: HeroSelection,
    pub extra_templates: BTreeSet<String>,
    pub extra_abilities: BTreeSet<String>,
    pub extra_items: BTreeSet<String>,
    pub include_all_units: bool,
    pub include_world: bool,
    pub include_hud: bool,
    pub include_particles: bool,
    pub include_audio: bool,
}

impl CookOptions {
    pub fn for_map(dota_dir: PathBuf, map: MapChoice, heroes: HeroSelection) -> Self {
        Self {
            dota_dir,
            tier: Tier::Bc,
            skip_mips: 0,
            map,
            heroes,
            extra_templates: BTreeSet::new(),
            extra_abilities: BTreeSet::new(),
            extra_items: BTreeSet::new(),
            include_all_units: true,
            include_world: true,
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

/// Coverage counts and outputs from `cook_pack`.
pub struct CookReport {
    pub cooked: Cooked,
    pub descriptor: Descriptor,
    pub pack_graph: [u8; 32],
    pub raw_bytes: u64,
    pub shard_count: usize,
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
            match msg {
                ServerMsg::MatchStart { info } => {
                    map = Some(MapChoice::from_map_id(info.map));
                    for pick in &info.picks {
                        if let Some(def) = dotaoss_core::hero_def(pick.hero) {
                            heroes.insert(def.key.to_owned());
                            for &ability in def.abilities {
                                if let Some(ab) = dotaoss_core::ability_def(ability) {
                                    abilities.insert(ab.key.to_owned());
                                }
                            }
                            if let Some(innate) = def.innate
                                && let Some(ab) = dotaoss_core::ability_def(innate)
                            {
                                abilities.insert(ab.key.to_owned());
                            }
                        }
                    }
                }
                ServerMsg::Snapshot { view } => {
                    ticks = ticks.max(view.tick);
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
                _ => {}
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
        skip_mips: 0,
        map: summary.map,
        heroes: HeroSelection::List(summary.heroes.clone()),
        extra_templates: summary.templates.clone(),
        extra_abilities: summary.abilities.clone(),
        extra_items: summary.items.clone(),
        include_all_units: false,
        include_world: true,
        include_hud: true,
        include_particles: true,
        include_audio: true,
    }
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
    let map_vpk_path = match options.map {
        MapChoice::Dota => {
            install = install.overlay("maps/dota.vpk")?;
            dota_dir.join("maps/dota.vpk")
        }
        MapChoice::Demo => {
            let demo_root = game_root.join("dota_addons/hero_demo");
            install = install.overlay_at(&demo_root, "maps/hero_demo_main.vpk")?;
            demo_root.join("maps/hero_demo_main.vpk")
        }
    };

    let catalog = Catalog::read(&install)?;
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

    // 1. Map / World + water flow map + cooked MapFrame & overview metadata.
    let mut map_world = None;
    let mut water_flow = None;
    let mut map_frame = None;
    let mut map_overview = None;
    if options.include_world {
        let world_path = options.map.world_path();
        if install.contains(world_path) {
            let loose_overview = match options.map {
                MapChoice::Dota => None,
                MapChoice::Demo => {
                    let path = game_root
                        .join("dota_addons/hero_demo/resource/overviews/hero_demo_main.txt");
                    fs::read(&path).ok()
                }
            };
            if let Some(bytes) = loose_overview.clone() {
                plan.set_overview(world_path, bytes);
            }
            map_overview = read_map_overview(&install, world_path, loose_overview.as_deref());
            map_world = Some(plan.world(world_path)?);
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
                map_frame = resolve_map_frame(&env, world_desc.as_ref(), map_overview.as_ref())
                    .map(|(frame, _)| frame);
            }
        }
    }

    // 2. Participating heroes (assembled with default cosmetics).
    let selected_heroes = resolve_heroes(&catalog, &options.heroes)?;
    let mut cooked_appearances = BTreeSet::new();
    let mut appearance_links: BTreeMap<String, Link<Appearance>> = BTreeMap::new();
    let mut hero_count = 0usize;
    let mut abilities = options.extra_abilities.clone();
    for hero_name in &selected_heroes {
        let Some(template) = catalog.named(hero_name) else {
            continue;
        };
        if template.model.is_none() || !cooked_appearances.insert(template.name.clone()) {
            continue;
        }
        let appearance = cosmetics.assemble(&install, template, &[], &mut plan)?;
        let link = plan.appearance(appearance)?;
        appearance_links.insert(template.name.clone(), link);
        hero_count += 1;
        if let Some(id) = dotaoss_core::hero_by_key(hero_name)
            && let Some(def) = dotaoss_core::hero_def(id)
        {
            for &ab in def.abilities {
                if let Some(ab_def) = dotaoss_core::ability_def(ab) {
                    abilities.insert(ab_def.key.to_owned());
                }
            }
            if let Some(innate) = def.innate
                && let Some(ab_def) = dotaoss_core::ability_def(innate)
            {
                abilities.insert(ab_def.key.to_owned());
            }
        }
    }

    // 3. Non-hero unit templates (creeps, towers, barracks, ancient, couriers, neutrals, etc.).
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
            unit_count += 1;
        }
    }
    let default_portrait = cosmetics.default_portrait(&mut plan)?;
    let appearances: Vec<AppearanceBinding> = appearance_links
        .into_iter()
        .map(|(name, appearance)| AppearanceBinding { name, appearance })
        .collect();

    // 4. Stock Panorama HUD layouts, stylesheets, fonts, localization, HudArt, ShopCatalog,
    //    DefaultKeymap, and AbilitySpecials.
    let mut hud_layouts = Vec::new();
    let mut hud_layout_manifest = Vec::new();
    let mut fonts = Vec::new();
    let mut locales = Vec::new();
    let mut hud_art = HudArt::default();
    let mut shop_catalog = ShopCatalog::default();
    let mut default_keymap = DefaultKeymap::default();
    let mut ability_specials = AbilitySpecials::default();
    let mut ability_fx_params = Vec::new();
    let mut scene_worlds: Vec<SceneWorldEntry> = Vec::new();
    let mut ui_particles: Vec<NamedParticle> = Vec::new();

    if install.contains("cfg/dotakeys.lst") {
        let key_bytes = install.read("cfg/dotakeys.lst")?;
        default_keymap = cook_keymap(&key_bytes)?;
    }

    if options.include_hud {
        let closure = PanoramaClosure::walk(&install)?;
        closure.schedule(&mut plan)?;
        let (discovered_maps, discovered_particles) =
            discover_panorama_scene_refs(&install, &closure.layouts);
        let mut overlaid_scene_vpks = 0usize;
        for map_name in discovered_maps {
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
            scene_worlds.push(SceneWorldEntry {
                name: map_name,
                world: world_link,
                cameras,
                particles,
            });
        }
        for particle_path in discovered_particles {
            if install.contains_resource(&particle_path)
                && let Ok(set) = plan.particle(&particle_path, Class::Hero)
            {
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
                plan.panorama_bytes(&logical, bytes)?;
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
                    plan.panorama_file(&path)?;
                    fonts.push(path);
                }
            }
        }

        // English localization tables (dota VPK + core panorama_english.txt).
        let mut loc_paths: Vec<String> = install
            .entries()
            .filter(|e| e.dir() == "resource/localization" && e.name().ends_with("_english"))
            .map(|e| e.path())
            .collect();
        loc_paths.sort();
        for path in loc_paths {
            plan.panorama_file(&path)?;
            locales.push(path);
        }
        let core_pano_loc = core_dir.join("panorama/localization/panorama_english.txt");
        if core_pano_loc.is_file() {
            let logical = "panorama/localization/panorama_english.txt".to_owned();
            let bytes = fs::read(&core_pano_loc)?;
            plan.panorama_bytes(&logical, bytes)?;
            locales.push(logical.clone());
            digest_files.push((logical, core_pano_loc));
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

        // Minimap overview texture resolved from `resource/overviews/<map>.txt`
        // plus stock minimap icon sprites (`materials/vgui/hud/minimap_*`).
        hud_art.minimap = schedule_minimap(&install, map_overview.as_ref(), &mut plan)?;
        hud_art.minimap_art = schedule_minimap_art(&install, &mut plan)?;

        // Portraits (topbar, vertical HUD selection, minimap icons), spell icons & item icons
        // indexed directly into `HudArt` (zero runtime path synthesis). Cook all roster hero
        // portraits so Hero Pick and the Heroes grid always display the complete stock roster.
        let mut hero_art_map: BTreeMap<u16, HeroArt> = BTreeMap::new();
        for hero_def in &dotaoss_core::HEROES {
            let hero_name = hero_def.key;
            let hero_id = hero_def.id;
            let mut schedule_opt = |path: String| -> Result<Option<Link<Texture>>> {
                if install.contains(&path) {
                    Ok(Some(plan.texture(&path, Class::Interface, Role::Colour)?))
                } else {
                    Ok(None)
                }
            };
            let portrait = schedule_opt(format!("panorama/images/heroes/{hero_name}_png.vtex_c"))?;
            let selection_portrait = schedule_opt(format!(
                "panorama/images/heroes/selection/{hero_name}_png.vtex_c"
            ))?;
            let minimap_icon = schedule_opt(format!(
                "panorama/images/heroes/icons/{hero_name}_png.vtex_c"
            ))?;
            if portrait.is_some() || selection_portrait.is_some() || minimap_icon.is_some() {
                hero_art_map.insert(
                    hero_id.0,
                    HeroArt {
                        hero_id: hero_id.0,
                        portrait,
                        selection_portrait,
                        minimap_icon,
                    },
                );
            }
        }
        hud_art.heroes = hero_art_map.into_values().collect();
        if install.contains("scripts/npc/npc_heroes.txt") {
            schedule_kv_tree(&install, &mut plan, "scripts/npc/npc_heroes.txt")?;
        }

        let ability_ids: BTreeMap<&'static str, AbilityId> = dotaoss_core::ABILITIES
            .iter()
            .filter(|def| !def.key.is_empty())
            .map(|def| (def.key, def.id))
            .collect();
        let mut ability_art_map: BTreeMap<u16, Link<Texture>> = BTreeMap::new();
        for ab_key in &abilities {
            let icon = format!("panorama/images/spellicons/{ab_key}_png.vtex_c");
            if install.contains(&icon) {
                let link = plan.texture(&icon, Class::Interface, Role::Colour)?;
                if let Some(&id) = ability_ids.get(ab_key.as_str()) {
                    ability_art_map.insert(id.0, link);
                }
            }
        }
        hud_art.abilities = ability_art_map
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
                if let Some(id) = dotaoss_core::item_by_key(item_key) {
                    item_art_map.insert(id.0, link);
                }
            }
        }
        hud_art.items = item_art_map
            .into_iter()
            .map(|(id, texture)| IconArt { id, texture })
            .collect();

        // Cooked KV AbilitySpecials for participating abilities and all items.
        let mut script_blobs: Vec<Vec<u8>> = Vec::new();
        for path in ["scripts/npc/items.txt", "scripts/npc/npc_abilities.txt"] {
            if let Ok(bytes) = install.read(path) {
                script_blobs.push(bytes);
            }
        }
        for hero_name in &selected_heroes {
            let script_path = format!("scripts/npc/heroes/{hero_name}.txt");
            if let Ok(bytes) = install.read(&script_path) {
                script_blobs.push(bytes);
            }
        }
        let script_refs: Vec<&[u8]> = script_blobs.iter().map(Vec::as_slice).collect();
        let filter = match options.heroes {
            HeroSelection::All => None,
            HeroSelection::List(_) => {
                let mut allowed: BTreeSet<String> =
                    abilities.iter().map(|k| k.to_ascii_lowercase()).collect();
                for hero_name in &selected_heroes {
                    if let Some(hero_id) = dotaoss_core::hero_by_key(hero_name)
                        && let Some(def) = dotaoss_core::hero_def(hero_id)
                        && let Some(talents) = def.talents
                    {
                        for talent in talents {
                            allowed.insert(talent.key().to_ascii_lowercase());
                        }
                    }
                }
                for def in &dotaoss_core::ITEMS {
                    if !def.key.is_empty() {
                        allowed.insert(def.key.to_ascii_lowercase());
                    }
                }
                for key in &item_keys {
                    allowed.insert(key.to_ascii_lowercase());
                }
                Some(allowed)
            }
        };
        (ability_specials, ability_fx_params) =
            cook_ability_specials_and_fx(&script_refs, filter.as_ref())?;
    }

    // 5. Particles & 6. Audio for participating heroes & abilities.
    let mut hero_scripts = Vec::new();
    let mut ability_scripts = Vec::new();
    let mut ability_particles = Vec::new();
    let mut sound_bank = None;
    let mut sound_count = 0usize;
    let mut particle_count = 0usize;

    let mut precached_particles = BTreeSet::new();
    let mut particle_folders = BTreeSet::new();
    let mut ability_particle_map: BTreeMap<String, Vec<String>> = BTreeMap::new();

    // Parse each hero's script (`scripts/npc/heroes/{hero}.txt` -> "DOTAHeroes" + "AbilityDefinitions").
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
            if options.include_particles
                && let Some(pfile) = block.nonempty("ParticleFile").filter(|s| *s != "0")
            {
                let norm = pfile.replace('\\', "/").to_ascii_lowercase();
                if let Some(prefix) = norm.strip_suffix(".pcf") {
                    particle_folders.insert(format!("{prefix}/"));
                } else {
                    precached_particles.insert(norm);
                }
            }
            block
                .walk_blocks(|key, rows| {
                    if key == "precache" {
                        for (field, value) in rows.children() {
                            let Some(val) = value.as_str() else {
                                continue;
                            };
                            if options.include_particles && field == "particle" {
                                precached_particles.insert(val.to_owned());
                            } else if options.include_particles && field == "particle_folder" {
                                let mut dir = val.replace('\\', "/").to_ascii_lowercase();
                                if !dir.ends_with('/') {
                                    dir.push('/');
                                }
                                particle_folders.insert(dir);
                            }
                        }
                    }
                    Ok(())
                })
                .map_err(|_| Error::Invalid("hero KV depth limit"))?;
            for (ab_name, ab_block) in block.children_of("AbilityDefinitions") {
                ab_block
                    .walk_blocks(|key, rows| {
                        if key == "precache" {
                            for (field, value) in rows.children() {
                                let Some(val) = value.as_str() else {
                                    continue;
                                };
                                if options.include_particles && field == "particle" {
                                    precached_particles.insert(val.to_owned());
                                    ability_particle_map
                                        .entry(ab_name.clone())
                                        .or_default()
                                        .push(val.to_owned());
                                } else if options.include_particles && field == "particle_folder" {
                                    let mut dir = val.replace('\\', "/").to_ascii_lowercase();
                                    if !dir.ends_with('/') {
                                        dir.push('/');
                                    }
                                    particle_folders.insert(dir);
                                }
                            }
                        }
                        Ok(())
                    })
                    .map_err(|_| Error::Invalid("ability KV depth limit"))?;
            }
        }
        if options.include_audio || options.include_particles || !selected_heroes.is_empty() {
            plan.sound_file(&script_path)?;
            hero_scripts.push(NamedPath {
                name: hero_name.clone(),
                path: script_path,
            });
        }
    }

    if options.include_particles {
        let hero_keys: Vec<String> = selected_heroes
            .iter()
            .filter_map(|name| {
                name.split_once("_hero_")
                    .map(|(_, short)| short.to_ascii_lowercase())
            })
            .collect();
        for entry in install.entries() {
            let path = entry.path();
            if !path.ends_with(".vpcf_c") {
                continue;
            }
            let in_folder = particle_folders.iter().any(|dir| path.starts_with(dir));
            let in_hero = hero_keys
                .iter()
                .any(|key| path.contains(&format!("/hero_{key}/")));
            if in_folder || in_hero {
                precached_particles.insert(path.trim_end_matches("_c").to_owned());
            }
        }
    }

    if options.include_audio
        || options.include_particles
        || !selected_heroes.is_empty()
        || unit_count > 0
    {
        for script_root in [
            "scripts/npc/npc_heroes.txt",
            "scripts/npc/npc_units.txt",
            "scripts/npc/npc_abilities.txt",
            "scripts/npc/items.txt",
        ] {
            if install.contains(script_root) {
                schedule_kv_tree(&install, &mut plan, script_root)?;
                ability_scripts.push(script_root.to_owned());
            }
        }
    }

    if options.include_particles {
        let (child_counts, child_refs) = inspect_particle_roots(&install, &precached_particles);
        let mut bound = BTreeSet::new();
        for ab_key in &abilities {
            let direct = ability_particle_map
                .get(ab_key)
                .and_then(|list| list.iter().find(|p| install.contains_resource(p)).cloned());
            let chosen = direct.or_else(|| {
                find_ability_particle(&precached_particles, &child_counts, &child_refs, ab_key)
            });
            if let Some(vpcf) = chosen
                && install.contains_resource(&vpcf)
            {
                let link = plan.particle(&vpcf, Class::Hero)?;
                let normalized = compiled(&vpcf);
                ability_particles.push(ParticleBinding {
                    ability: ab_key.clone(),
                    path: normalized,
                    set: link,
                });
                bound.insert(vpcf);
                particle_count += 1;
            }
        }
        // Also cook a bounded set of remaining hero precached particles.
        for vpcf in precached_particles.iter().take(16) {
            if !bound.contains(vpcf) && install.contains_resource(vpcf) {
                plan.particle(vpcf, Class::Hero)?;
                particle_count += 1;
            }
        }
    }

    if options.include_audio {
        sound_bank = cook_sound_bank(&install, &hero_scripts, &mut plan, &mut sound_count)?;
    }

    let digest_refs: Vec<(&str, &Path)> = digest_files
        .iter()
        .map(|(label, path)| (label.as_str(), path.as_path()))
        .collect();
    let digest = mount_digest(&digest_refs)?;
    let cooked = plan.cook(&install, digest)?;
    let pack = Pack::open(&cooked.bytes.index, cooked.identity)?;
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
    let shard_count = cooked.bytes.shards.len();

    let descriptor = Descriptor {
        identity: cooked.identity,
        graph: pack_graph,
        map_world,
        water_flow,
        map_frame,
        hud_layouts,
        hud_layout_manifest,
        fonts,
        locales,
        hud_art,
        shop_catalog,
        default_keymap,
        ability_specials,
        sound_bank,
        ability_scripts,
        hero_scripts,
        ability_particles,
        ability_fx_params,
        appearances,
        default_portrait,
        scene_worlds,
        ui_particles,
    };

    Ok(CookReport {
        cooked,
        descriptor,
        pack_graph,
        raw_bytes,
        shard_count,
        total_entries,
        kind_counts,
        hero_count,
        unit_count,
        hud_layout_count: 0, // filled below
        font_count: 0,
        locale_count: 0,
        particle_count,
        sound_count,
    })
    .map(|mut r| {
        r.hud_layout_count = r.descriptor.hud_layouts.len();
        r.font_count = r.descriptor.fonts.len();
        r.locale_count = r.descriptor.locales.len();
        r
    })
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

fn schedule_minimap_art(install: &Install, plan: &mut Plan) -> Result<crate::MinimapArt> {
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
    Ok(crate::MinimapArt {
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
            return Ok(Some(plan.texture(color, Class::Interface, Role::Colour)?));
        }
    }
    Ok(None)
}

fn cook_sound_bank(
    install: &Install,
    hero_scripts: &[NamedPath],
    plan: &mut Plan,
    sound_count: &mut usize,
) -> Result<Option<Link<crate::SoundBank>>> {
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
        cooker.npc(&mut read, &hero.path, &hero.name).ok();
    }

    let mut bindings =
        gemdota2_audio::Bindings::read(&mut read).map_err(|_| Error::Invalid("sound bindings"))?;
    bindings.resolve(&cooker);

    let known_events: BTreeSet<String> = cooker.graph.event_names().map(str::to_owned).collect();
    let mut bound_abilities = Vec::new();
    let mut event_names = BTreeSet::new();
    for def in &dotaoss_core::HEROES {
        for &ab in def.abilities.iter().chain(&def.innate) {
            if let Some(ab_def) = dotaoss_core::ability_def(ab) {
                let mut found = false;
                for name in bindings.events(gemdota2_audio::Trigger::AbilityCast, ab_def.key) {
                    if known_events.contains(name) {
                        event_names.insert(name.to_owned());
                        found = true;
                    }
                }
                if found && !bound_abilities.contains(&ab.0) {
                    bound_abilities.push(ab.0);
                }
            }
        }
    }
    if event_names.is_empty() {
        return Ok(None);
    }

    let roots: Vec<&str> = event_names.iter().map(String::as_str).collect();
    let catalog = gemdota2_audio::Catalog::compile(&cooker.graph, routing, roots)
        .map_err(|_| Error::Invalid("sound catalog"))?;
    let catalog = std::sync::Arc::new(catalog);

    let mut scheduled_clips = BTreeSet::new();
    for clip_id in catalog.clips() {
        let clip_path = catalog.path(clip_id);
        let target = compiled(clip_path);
        if scheduled_clips.insert(target) && install.contains_resource(clip_path) {
            plan.source_sound(clip_path)?;
            *sound_count += 1;
        }
    }

    let encoded = gemdota2_audio::SoundBank {
        catalog,
        bindings,
        bound_abilities,
    }
    .encode()
    .map_err(|_| Error::Invalid("sound bank encoding"))?;
    let link = plan.sound_bank(encoded)?;
    *sound_count += 1;
    Ok(Some(link))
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

fn find_ability_particle(
    precached: &BTreeSet<String>,
    child_counts: &BTreeMap<String, usize>,
    referenced_children: &BTreeSet<String>,
    ability_key: &str,
) -> Option<String> {
    let needle = ability_key.to_ascii_lowercase();
    let compact = needle.replace('_', "");
    let words: Vec<&str> = needle.split('_').filter(|w| w.len() >= 3).collect();
    if words.is_empty() {
        return None;
    }
    let min_word_hits = words.len().min(2);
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
            let exact = stem.contains(&needle) || file_compact.contains(&compact);
            let tokens: Vec<&str> = stem.split('_').filter(|t| !t.is_empty()).collect();
            let hits = words
                .iter()
                .filter(|&&w| {
                    stem.contains(w)
                        || (w.len() >= 5 && tokens.iter().any(|&t| within_one_edit(w, t)))
                })
                .count();
            if !exact && hits < min_word_hits {
                return None;
            }
            let children = child_counts.get(&comp).copied().unwrap_or(0);
            Some((
                children > 0,
                exact,
                hits,
                children,
                std::cmp::Reverse(p.len()),
                p,
            ))
        })
        .max()
        .map(|(_, _, _, _, _, p)| p.clone())
}

/// Count resident `Appearance` entries in a pack index.
pub fn count_appearances(pack: &Pack) -> usize {
    pack.keys::<Appearance>().count()
}

fn schedule_kv_tree(install: &Install, plan: &mut Plan, root: &str) -> Result<()> {
    let mut visited = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        if !visited.insert(path.clone()) || !install.contains(&path) {
            continue;
        }
        if visited.len() > 1024 {
            return Err(Error::Limit("NPC script includes"));
        }
        plan.sound_file(&path)?;
        let bytes = install.read(&path)?;
        let Ok(raw) = text(&bytes) else {
            continue;
        };
        let Ok(tree) = parse_ordered(raw) else {
            continue;
        };
        let parent_dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        for (key, value) in tree.children() {
            if key == "#base"
                && let Some(inc) = value.as_str()
            {
                let child = if parent_dir.is_empty() {
                    inc.to_owned()
                } else {
                    format!("{parent_dir}/{inc}")
                };
                if !visited.contains(&child) {
                    pending.push(child);
                }
            }
        }
    }
    Ok(())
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
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut maps = BTreeSet::new();
    let mut particles = BTreeSet::new();
    for layout_path in layouts {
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
                        && let Some(map) = crate::descriptor::normalize_scene_map_name(&attr.value)
                    {
                        maps.insert(map);
                    } else if (attr.name.eq_ignore_ascii_case("particleName")
                        || attr.name.eq_ignore_ascii_case("particle"))
                        && let Some(path) =
                            crate::descriptor::normalize_ui_particle_path(&attr.value)
                    {
                        particles.insert(path);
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
                let name = entity.text("targetname").unwrap_or_default().to_owned();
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
                && let Some(effect_path) = crate::descriptor::normalize_ui_particle_path(effect_raw)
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
}
