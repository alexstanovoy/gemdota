//! Step 1: gameplay maps, water flow, cooked `MapFrame`, minimap overviews, and standing units.
use super::{CookOptions, CookOutput, MapChoice};
use crate::{
    Catalog, Error, Install, Plan, Result,
    install::compiled,
    partition::{self, PartitionRoots},
    standing::{standing_units, worn_effects},
    world::{entity_lumps, read_map_overview, resolve_map_frame},
};
use dotaoss_proto::MapId;
use gemdota2_assets::{
    Link, MapAssets, Texture,
    texture::{Class, Role},
};
use heatel::{Budget, Resource};
use heatel_dota::world::DotaEnvironment;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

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

pub(super) struct CookedMaps {
    pub(super) primary_map_id: u16,
    pub(super) maps: Vec<MapAssets>,
    pub(super) sound_maps: Vec<(u16, MapChoice)>,
}

pub(super) fn push_demo_digest_files(demo_root: &Path, digest_files: &mut Vec<(String, PathBuf)>) {
    for rel in DEMO_LOOSE_FILES {
        let candidate = demo_root.join(rel);
        if candidate.is_file() {
            digest_files.push((format!("hero_demo/{rel}"), candidate));
        }
    }
}

pub(super) fn cook_maps(
    options: &CookOptions,
    install: &mut Install,
    game_root: &Path,
    catalog: &mut Catalog,
    primary_map_id: u16,
    out: &mut CookOutput<'_>,
) -> Result<CookedMaps> {
    let plan = &mut *out.plan;
    let roots = &mut *out.roots;
    let digest_files = &mut *out.digest_files;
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
            install,
            game_root,
            options.map,
            options.include_hud,
            catalog,
            plan,
            digest_files,
        )? {
            record_map_roots(roots, options.map, &primary);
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
            push_demo_digest_files(&demo_root, digest_files);
            if let Some(demo) = cook_map(
                install,
                game_root,
                MapChoice::Demo,
                options.include_hud,
                catalog,
                plan,
                digest_files,
            )? {
                record_map_roots(roots, MapChoice::Demo, &demo);
                sound_maps.push((demo.map_id, MapChoice::Demo));
                maps.push(demo);
            }
        }
    }
    Ok(CookedMaps {
        primary_map_id,
        maps,
        sound_maps,
    })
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

/// The texture with the colours of a compiled material.
pub(super) fn material_colour(install: &Install, material: &str) -> Result<Option<String>> {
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
