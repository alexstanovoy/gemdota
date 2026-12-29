//! Step 4: Panorama HUD layouts, stylesheets, scene worlds, UI particles, fonts, localization,
//! ShopCatalog, DefaultKeymap, hero/ability/item art, and minimap sheets.
use super::{
    CookOutput, CookSources, HeroSelection, InstallPaths, MapChoice,
    heroes::CookedHeroes,
    map::{CookedMaps, material_colour, push_demo_digest_files},
    scripts::CookedScripts,
};
use crate::{
    Error, Install, PanoramaClosure, Plan, Result,
    closure::{
        HUD_BUFF_ICON_PATHS, ROOT_BOOT, ROOT_CORE, ROOT_DASHBOARD, ROOT_EXTRAS, ROOT_HERO_PICK,
        ROOT_SETTINGS, ROOT_TOOLTIPS, WORLD_HEALTHBAR_IMAGE_PATHS,
    },
    fields::Fields,
    hud::{cook_keymap, cook_locale_table, cook_shop_catalog},
    install::compiled,
    item_faces::{ITEM_FACES, picture_path},
    partition::ScenePartitionInput,
};
use gemdota_assets::{
    DefaultKeymap, HeroArt, HeroScriptMeta, IconArt, ItemFaceArt, Link, MinimapArt, MinimapIcon,
    NamedParticle, NamedPath, SceneCamera, SceneParticleEmitter, SceneWorldEntry, ShopCatalog,
    SourcePanorama, Texture,
    texture::{Class, Role},
};
use heatel::{
    Budget,
    kv3::Value,
    panorama::{Panel as PanoramaPanel, read_layout_in},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const MAX_FONT_BYTES: u64 = 16 << 20;
const PRIMARY_FONT_FILE: &str = "radiance-regular.otf";
/// Largest film of a hero. The largest in the game take 8 MB.
const MAX_HERO_FILM_BYTES: u64 = 32 << 20;

pub(super) struct CookedInterface {
    pub(super) hud_layouts: Vec<String>,
    pub(super) hud_layout_manifest: Vec<NamedPath>,
    pub(super) fonts: Vec<String>,
    pub(super) locales: Vec<String>,
    pub(super) hero_art: Vec<HeroArt>,
    pub(super) minimap: Option<Link<Texture>>,
    pub(super) minimap_art: MinimapArt,
    pub(super) unit_icons: MinimapArt,
    pub(super) ability_icons: Vec<IconArt>,
    pub(super) item_icons: Vec<IconArt>,
    pub(super) item_faces: Vec<ItemFaceArt>,
    pub(super) shop_catalog: ShopCatalog,
    pub(super) default_keymap: DefaultKeymap,
    pub(super) scene_worlds: Vec<SceneWorldEntry>,
    pub(super) ui_particles: Vec<NamedParticle>,
    pub(super) panorama: Option<PanoramaClosure>,
    pub(super) hero_meta: Vec<HeroScriptMeta>,
}

pub(super) fn cook_interface(
    sources: &CookSources<'_>,
    install: &mut Install,
    paths: &InstallPaths<'_>,
    cooked_maps: &CookedMaps,
    heroes: &CookedHeroes,
    scripts: &CookedScripts,
    out: &mut CookOutput<'_>,
) -> Result<CookedInterface> {
    let CookSources {
        options,
        catalog,
        cosmetics,
    } = *sources;
    let InstallPaths {
        dota_dir,
        game_root,
        core_dir,
    } = *paths;
    let primary_map_id = cooked_maps.primary_map_id;
    let maps = &cooked_maps.maps;
    let plan = &mut *out.plan;
    let digest_files = &mut *out.digest_files;
    let roots = &mut *out.roots;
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
            push_demo_digest_files(&demo_root, digest_files);
        }
        let closure = PanoramaClosure::walk(install)?;
        let (boot_pano_ids, image_ids_by_path) = closure.schedule_with_ids(plan)?;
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
            if (mask & ROOT_BOOT) != 0 {
                roots.boot.extend(ids.iter().copied());
            } else if hud_icon_paths.contains(img_path.as_str()) {
                roots.hud_icons.extend(ids.iter().copied());
            } else if (mask & (ROOT_DASHBOARD | ROOT_CORE | ROOT_HERO_PICK)) != 0 {
                roots.menu.extend(ids.iter().copied());
            } else if mask == ROOT_SETTINGS {
                roots.settings.extend(ids.iter().copied());
            } else if (mask & (ROOT_SETTINGS | ROOT_TOOLTIPS)) != 0 {
                // Images shared between Settings/Hero-Showcase tooltips and HUD live in
                // `hud_icons` (present in `Settings`, `Selection`, Hero Showcase, and `MatchCore`)
                // so Menu NEVER drags `match_core` into blocking loads!
                roots.hud_icons.extend(ids.iter().copied());
            } else if mask == ROOT_EXTRAS {
                roots.ui_extras.extend(ids.iter().copied());
            } else {
                roots
                    .match_core
                    .entry(img_path.clone())
                    .or_default()
                    .extend(ids.iter().copied());
            }
        }

        let SceneRefs {
            maps: discovered_maps,
            particles: discovered_particles,
            started,
        } = discover_panorama_scene_refs(install, &closure.layouts, &closure.layout_roots)?;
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
                extract_scene_world_entities(install, &world_path, &started, plan)?;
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
        minimap_art = schedule_sheet(install, "materials/vgui/hud/minimap_sheet.vmat", plan)?;
        let camera = compiled("materials/vgui/hud/minimap_camerabounds.vmat");
        if install.contains(&camera)
            && let Some(colour) = material_colour(install, &camera)?
        {
            let camera = plan.texture(&colour, Class::Interface, Role::Colour)?;
            roots.hud_icons.insert(camera.id());
            minimap_art.camera = Some(camera);
        }
        let faces = "materials/vgui/hud/minimap_hero_sheet.vmat";
        unit_icons = schedule_sheet(install, faces, plan)?;
        unit_icons.icons = unit_faces(&unit_icons.icons, catalog.iter());
        // What stands beside its hero in the list of bodies has a picture of its own.
        let has_row = |unit: &&crate::catalog::UnitTemplate| {
            unit.hero.is_none() && unit.considered_hero && unit.has_inventory
        };
        for unit in catalog.iter().filter(has_row) {
            let name = gemdota_assets::unit_picture_name(&unit.name);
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
        let mut loadout_pedestal_roots: BTreeSet<gemdota_assets::Id> = BTreeSet::new();
        for hero_def in &dotaoss_core::HEROES {
            let hero_name = hero_def.key;
            let hero_id = hero_def.id;
            let mut schedule_into = |path: String,
                                     bucket: &mut BTreeSet<gemdota_assets::Id>|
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
            let is_selected = heroes.selected_heroes.iter().any(|s| s == hero_name);
            let film = if is_selected {
                hero_film(dota_dir, hero_name, plan, digest_files)?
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
                    .map_or(gemdota_assets::Scale::ONE, |u| u.loadout_scale);
                Some(cosmetics.loadout_portrait_for(hero_name, hero_scale, install, plan)?)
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
            let bucket_name = gemdota_assets::HERO_LOADOUT_SCENE_BUCKET.to_owned();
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
        for ab_key in &heroes.abilities {
            let Some(&id) = heroes.ability_ids.get(ab_key.as_str()) else {
                continue;
            };
            let is_innate = scripts.innate_ability_keys.contains(ab_key)
                || dotaoss_core::ability_def(id).is_some_and(|d| d.innate);
            if let Some(icon) = resolve_ability_icon_path(
                install,
                ab_key,
                scripts
                    .ability_texture_names
                    .get(ab_key)
                    .map(String::as_str),
                is_innate,
            ) {
                let link = plan.texture(&icon, Class::Interface, Role::Colour)?;
                roots.hud_icons.insert(link.id());
                ability_art_map.insert(id.0, link);
            }
        }
        for key in heroes
            .selected_heroes
            .iter()
            .flat_map(|hero| empty_slots(hero))
        {
            let icon = gemdota_assets::ability_icon_path(key);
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
            if let Some(icon_path) = resolve_item_icon_path(install, item_key) {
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

    Ok(CookedInterface {
        hud_layouts,
        hud_layout_manifest,
        fonts,
        locales,
        hero_art,
        minimap,
        minimap_art,
        unit_icons,
        ability_icons,
        item_icons,
        item_faces,
        shop_catalog,
        default_keymap,
        scene_worlds,
        ui_particles,
        panorama,
        hero_meta,
    })
}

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
    gemdota_video::Film::read(bytes.as_slice().into()).map_err(|_| Error::Invalid("hero film"))?;
    digest_files.push((path.clone(), file));
    plan.panorama_bytes(&path, bytes).map(Some)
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
        icons: crate::hud::sheet_icons(&install.read(regions)?, sheet)?,
        camera: None,
    })
}

/// The icon of each unit whose class has one among those of the heroes, by the name of the unit.
fn unit_faces<'a>(
    icons: &[MinimapIcon],
    units: impl Iterator<Item = &'a crate::catalog::UnitTemplate>,
) -> Vec<MinimapIcon> {
    let face = |unit: &crate::catalog::UnitTemplate| {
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

/// The abilities that a hero has in its slots only until a match puts others there.
fn empty_slots(hero: &str) -> impl Iterator<Item = &'static str> {
    let hero = dotaoss_core::hero_by_key(hero).and_then(dotaoss_core::hero_data);
    let abilities = hero.map_or(&[][..], |hero| hero.abilities).iter().copied();
    abilities.filter(|key| dotaoss_proto::AbilityId::from_key(key).is_none())
}

fn resolve_ability_icon_path(
    install: &Install,
    ab_key: &str,
    texture_override: Option<&str>,
    is_innate: bool,
) -> Option<String> {
    const INNATE_ICON: &str = "panorama/images/hud/facets/innate_icon_png.vtex_c";
    if let Some(tex) = texture_override {
        let candidate = gemdota_assets::ability_icon_path(tex);
        if install.contains(&candidate) {
            return Some(candidate);
        }
    }
    let direct = gemdota_assets::ability_icon_path(ab_key);
    if install.contains(&direct) {
        return Some(direct);
    }
    if is_innate && install.contains(INNATE_ICON) {
        return Some(INNATE_ICON.to_owned());
    }
    None
}

pub(super) fn resolve_item_icon_path(install: &Install, item_key: &str) -> Option<String> {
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
pub(super) struct SceneRefs {
    pub(super) maps: BTreeMap<String, bool>,
    pub(super) particles: BTreeMap<String, bool>,
    /// Entities of scenes that a handler of a layout starts.
    pub(super) started: BTreeSet<String>,
}

/// The handlers in which the interface heeds what they tell the entities of a scene.
const SCENE_HANDLERS: [&str; 2] = ["onselect", "ondeselect"];

/// The entities that a handler such as `DOTAGlobalSceneFireEntityInput( HomeButtonMap,
/// ui_home_embers, start, 1 )` starts.
pub(super) fn started_entities(handler: &str) -> impl Iterator<Item = String> {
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

pub(super) fn discover_panorama_scene_refs(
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
                            gemdota_assets::descriptor::normalize_scene_map_name(&attr.value)
                    {
                        maps.entry(map).and_modify(|d| *d |= dash).or_insert(dash);
                    } else if (attr.name.eq_ignore_ascii_case("particleName")
                        || attr.name.eq_ignore_ascii_case("particle"))
                        && let Some(path) =
                            gemdota_assets::descriptor::normalize_ui_particle_path(&attr.value)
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
pub(super) fn extract_scene_world_entities(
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
                        gemdota_assets::descriptor::normalize_ui_particle_path(effect_raw)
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
