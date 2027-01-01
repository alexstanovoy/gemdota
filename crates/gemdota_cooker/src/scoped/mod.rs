//! Fast scoped pack cooking for `.drp` replays and general `(map, heroes)` packs.
mod effects;
mod heroes;
mod interface;
mod map;
mod scripts;
mod sounds;
mod units;

pub use heroes::{HeroKit, all_hero_kits, count_appearances};

use crate::{
    Catalog, Cooked, Cosmetics, Error, Install, Plan, Result,
    install::mount_digest,
    partition::{self, PartitionAudit, PartitionRoots},
};
use dotaoss_proto::{MapId, ReplayRecord, ServerMsg};
use dotaoss_replay::reader::ReplayPlayer;
use gemdota_assets::{BootDescriptor, Codec, Kind, MatchDescriptor, Pack, Tier};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

const MAX_REPLAY_BYTES: u64 = 256 << 20;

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
    pub zstd_level: i32,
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
    /// Optional target CAS store directory to stream verified `.gd2b` blobs into as workers finish.
    pub stream_to_cache: Option<PathBuf>,
    /// Optional previous CAS store directory to reuse unchanged bundles from when `encoder.txt` matches.
    pub reuse_cache: Option<PathBuf>,
}

impl CookOptions {
    pub fn for_map(dota_dir: PathBuf, map: MapChoice, heroes: HeroSelection) -> Self {
        Self {
            dota_dir,
            tier: Tier::Bc,
            codec: Codec::Zstd,
            zstd_level: crate::codec::DEFAULT_ZSTD_LEVEL,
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
            stream_to_cache: None,
            reuse_cache: None,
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
                            heroes::collect_hero_abilities(def.key, &mut abilities);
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
        zstd_level: crate::codec::DEFAULT_ZSTD_LEVEL,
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
        stream_to_cache: None,
        reuse_cache: None,
    }
}

pub(super) struct CookSources<'a> {
    pub(super) options: &'a CookOptions,
    pub(super) catalog: &'a Catalog,
    pub(super) cosmetics: &'a Cosmetics,
}

pub(super) struct InstallPaths<'a> {
    pub(super) dota_dir: &'a Path,
    pub(super) game_root: &'a Path,
    pub(super) core_dir: &'a Path,
}

pub(super) struct CookOutput<'a> {
    pub(super) plan: &'a mut Plan,
    pub(super) roots: &'a mut PartitionRoots,
    pub(super) digest_files: &'a mut Vec<(String, PathBuf)>,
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
            map::push_demo_digest_files(&demo_root, &mut loose_digest_files);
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
    let mut cooked_maps = map::cook_maps(
        options,
        &mut install,
        game_root,
        &mut catalog,
        primary_map_id,
        &mut CookOutput {
            plan: &mut plan,
            roots: &mut roots,
            digest_files: &mut digest_files,
        },
    )?;

    let sources = CookSources {
        options,
        catalog: &catalog,
        cosmetics: &cosmetics,
    };
    let paths = InstallPaths {
        dota_dir,
        game_root,
        core_dir: &core_dir,
    };

    // 2. Participating heroes (assembled with default cosmetics).
    let mut cooked_heroes = heroes::cook_heroes(
        &sources,
        &install,
        &mut CookOutput {
            plan: &mut plan,
            roots: &mut roots,
            digest_files: &mut digest_files,
        },
    )?;

    // 3. Non-hero unit templates (creeps, towers, barracks, ancient, couriers, neutrals, summons).
    let cooked_units = units::cook_units(
        &sources,
        &install,
        &mut cooked_heroes,
        &mut cooked_maps.maps,
        &mut CookOutput {
            plan: &mut plan,
            roots: &mut roots,
            digest_files: &mut digest_files,
        },
    )?;

    // 3b. Parse `npc_abilities.txt` and each selected hero script once for presentation-only
    //     metadata: ability icon overrides (`AbilityTextureName`), innate flags, particle hints,
    //     and audio scripts. Gameplay values live exclusively in `dotaoss_core`.
    let cooked_scripts = scripts::cook_scripts(options, &install, &mut cooked_heroes)?;

    // 4. Stock Panorama HUD layouts, stylesheets, fonts, localization, HUD art, ShopCatalog,
    //    and DefaultKeymap.
    let cooked_interface = interface::cook_interface(
        &sources,
        &mut install,
        &paths,
        &cooked_maps,
        &cooked_heroes,
        &cooked_scripts,
        &mut CookOutput {
            plan: &mut plan,
            roots: &mut roots,
            digest_files: &mut digest_files,
        },
    )?;

    // 5. Particles & model combat geometry for participating heroes & abilities.
    let cooked_effects = effects::cook_effects(
        options,
        &install,
        &catalog,
        &cooked_heroes,
        &cooked_units,
        &mut CookOutput {
            plan: &mut plan,
            roots: &mut roots,
            digest_files: &mut digest_files,
        },
    )?;

    // 6. Audio for participating heroes, abilities, maps, and interface.
    let cooked_sounds = sounds::cook_sounds(
        options,
        &install,
        &cooked_maps,
        &cooked_heroes,
        &cooked_scripts,
        (&cooked_interface.panorama, &cooked_effects.cooked_models),
        &mut CookOutput {
            plan: &mut plan,
            roots: &mut roots,
            digest_files: &mut digest_files,
        },
    )?;

    let cursors = match options.include_hud {
        true => crate::cursors::cook_cursors(&options.dota_dir)?,
        false => Vec::new(),
    };
    let boot_descriptor = BootDescriptor {
        primary_map_id,
        maps: cooked_maps.maps,
        hud_layouts: cooked_interface.hud_layouts,
        hud_layout_manifest: cooked_interface.hud_layout_manifest,
        fonts: cooked_interface.fonts,
        locales: cooked_interface.locales,
        hero_art: cooked_interface.hero_art,
        default_keymap: cooked_interface.default_keymap,
        sound_bank: cooked_sounds.sound_bank,
        hero_meta: cooked_interface.hero_meta,
        appearances: cooked_units.appearances,
        default_portrait: cooked_units.default_portrait,
        scene_worlds: cooked_interface.scene_worlds,
        ui_particles: cooked_interface.ui_particles,
        cursors,
    };
    let hero_demo = if options.include_hud {
        crate::hero_demo::cook_hero_demo_addon(&install, &mut plan, &mut roots.match_core)?
    } else {
        None
    };

    let match_descriptor = MatchDescriptor {
        minimap: cooked_interface.minimap,
        minimap_art: cooked_interface.minimap_art,
        unit_icons: cooked_interface.unit_icons,
        ability_icons: cooked_interface.ability_icons,
        item_icons: cooked_interface.item_icons,
        item_faces: cooked_interface.item_faces,
        shop_catalog: cooked_interface.shop_catalog,
        ability_particles: cooked_effects.ability_particles,
        unit_combat_meta: cooked_effects.unit_combat_meta,
        selection_particles: cooked_effects.selection_particles,
        forms: cooked_units.form_bindings,
        gestures: crate::gestures::bindings()?,
        body_changes: crate::bodies::changes()?,
        body_limits: crate::bodies::limits(&catalog),
        pings: cooked_effects.pings,
        hero_demo,
    };
    roots.boot_descriptor = Some(plan.set_boot_descriptor(boot_descriptor.clone()));
    roots.match_descriptor = Some(plan.set_match_descriptor(match_descriptor.clone()));

    let digest_refs: Vec<(&str, &Path)> = digest_files
        .iter()
        .map(|(label, path)| (label.as_str(), path.as_path()))
        .collect();
    let digest = mount_digest(&digest_refs)?;
    let stamp = crate::codec::encoder_stamp(options.codec, options.zstd_level);
    let stream_cache = options
        .stream_to_cache
        .as_ref()
        .map(gemdota_assets::Cache::new);
    let previous = options
        .reuse_cache
        .as_ref()
        .map(|dir| {
            gemdota_assets::Previous::open_for_encoder(
                gemdota_assets::Cache::new(dir),
                options.tier,
                &stamp,
            )
        })
        .transpose()?
        .flatten();
    let cooked = plan.cook_partitioned_with(
        &install,
        digest,
        options.codec,
        crate::plan::EncodeOptions {
            zstd_level: Some(options.zstd_level),
            stream_to: stream_cache.as_ref(),
            reuse_from: previous.as_ref(),
        },
        |writer, entry_keys| {
            roots.entry_keys = entry_keys;
            partition::build_partition_layout(writer, &roots)
        },
    )?;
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
    let stored_bytes = cooked.store.total_stored_bytes();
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
        hero_count: cooked_heroes.hero_count,
        unit_count: cooked_units.unit_count,
        hud_layout_count,
        font_count,
        locale_count,
        particle_count: cooked_effects.particle_count,
        sound_count: cooked_sounds.sound_count,
    })
}

pub(super) fn normalize_asset_path(raw: &str) -> String {
    raw.replace('\\', "/").to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{
        effects::{attack_animation_particles, extract_model_combat_geom},
        interface::{
            discover_panorama_scene_refs, extract_scene_world_entities, resolve_item_icon_path,
            started_entities,
        },
        units::hero_particle_subdir,
        *,
    };
    use crate::{PanoramaClosure, install::compiled, world::read_map_overview};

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
        let loose = gemdota_scratch::Scratch::new("broken_model");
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
            let scratch = gemdota_scratch::Scratch::new(tag);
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
