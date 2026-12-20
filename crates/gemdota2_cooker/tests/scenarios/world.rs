use gemdota2_assets::{Asset, Tier};
use gemdota2_cooker::{Install, Plan};

#[test]
fn world_reaches_map_models_material_overrides_and_grass() {
    let map = Install::open(std::env::var_os("DOTA_DIR").unwrap())
        .unwrap()
        .overlay("maps/dota.vpk")
        .unwrap();
    let path = "maps/dota/world.vwrld_c";
    let authored = map.world(path).unwrap();
    let mut plan = Plan::new(Tier::Bc, 0);
    let world = plan.place_world(&map, path).unwrap();
    world.inspect(Tier::Bc).unwrap();
    assert_eq!(
        world.cook_stats.total_placements as usize,
        authored.geometry.placements.len()
    );
    assert_eq!(world.grass.len(), 1);
    assert_eq!(world.particles.len(), authored.particles.len());
    let lighting = world.lighting.as_ref().expect("cooked map lighting");
    assert!(!lighting.zones.is_empty());
    assert!(lighting.fog_exponent > 0.0);
    assert!(lighting.exposure > 0.0);
    let map_frame = world.map_frame.expect("cooked map frame");
    assert_eq!(map_frame.sim_offset, [9216, 9216]);
    assert_eq!(map_frame.fog_bounds, [-256, -256, 18944, 18944]);
    assert_eq!(map_frame.minimap_bounds, [-256, -256, 18944, 18944]);
    let hf = world.heightfield.as_ref().expect("cooked heightfield");
    assert_eq!(hf.size, [129, 129]);
    assert_eq!(hf.min_xy, [-256, -256]);
    assert!(hf.cell_q16 > 0);
    assert_eq!(hf.heights.len(), 129 * 129);
    let fragments = authored
        .geometry
        .placements
        .iter()
        .filter(|p| p.draw_call.is_some())
        .count();
    let with_body = world.cook_stats.body_selected_placements;
    println!(
        "{} placements, {fragments} fragments, {with_body} entity bodies, {} chunks, {} prop groups, {} emitters, {} light zones, fog_exp={}, turn_secs={}, exposure={}, map_frame={:?}",
        world.cook_stats.total_placements,
        world.chunks.len(),
        world.prop_groups.len(),
        world.particles.len(),
        lighting.zones.len(),
        lighting.fog_exponent,
        lighting.turn_secs,
        lighting.exposure,
        world.map_frame,
    );
    for (i, z) in lighting.zones.iter().enumerate() {
        println!(
            "  zone[{i}] center={:?} r=[{}, {}] day_sun={:?} day_amb={:?} night_sun={:?} veil_day=({}, {:?}) sun_dir={:?} amb_dir={:?}",
            z.center,
            z.inner,
            z.outer,
            z.day.sun,
            z.day.ambient,
            z.night.sun,
            z.day.veil_darkness,
            z.day.veil_tint,
            z.day.sun_direction,
            z.day.ambient_direction,
        );
    }
    assert!(fragments > 0);
    assert!(with_body > 0);
    assert_eq!(world.cook_stats.dropped_missing_model, 0);
    assert_eq!(world.cook_stats.dropped_missing_material, 0);
    assert_eq!(world.cook_stats.dropped_unknown_lut_ops, 0);
    assert_eq!(world.cook_stats.truncated_entities, 0);

    // Wire round-trip via Pack Writer + Pack decode verifies exact WorldLighting, MapFrame & HeightField serialization.
    let mut writer = gemdota2_assets::Writer::new(
        gemdota2_assets::Identity::new(
            gemdota2_cooker::COOK_FINGERPRINT,
            [1; 32],
            [2; 32],
            Tier::Bc,
        ),
        1 << 20,
    )
    .unwrap();
    let link = gemdota2_assets::Link::<gemdota2_assets::World>::world(path).unwrap();
    // Insert only the world lighting, point lights, blockers, trees, map frame, and heightfield in a minimal synthetic World to verify wire round-trip
    // without needing to insert all chunk dependencies.
    let mut probe_lighting = world.lighting.clone();
    if let Some(ref mut l) = probe_lighting {
        l.cloud_texture = None;
        l.fow_clouds_texture = None;
        l.height_fog_texture0 = None;
        l.height_fog_texture1 = None;
        l.height_fog_opacity_map = None;
        l.height_fog_flow_map = None;
    }
    let probe = gemdota2_assets::World {
        chunks: Vec::new(),
        prop_groups: Vec::new(),
        cook_stats: world.cook_stats,
        water_z: world.water_z,
        grass: Vec::new(),
        particles: Vec::new(),
        sky: None,
        sky_yaw_deg: world.sky_yaw_deg,
        lighting: probe_lighting.clone(),
        point_lights: world.point_lights.clone(),
        fow_blockers: world.fow_blockers.clone(),
        trees: world.trees.clone(),
        map_frame: world.map_frame,
        heightfield: world.heightfield.clone(),
    };
    writer.insert(link, &probe).unwrap();
    let encoded = writer.finish().unwrap();
    let pack = gemdota2_assets::Pack::open(
        &encoded.manifest,
        gemdota2_assets::Identity::new(
            gemdota2_cooker::COOK_FINGERPRINT,
            [1; 32],
            [2; 32],
            Tier::Bc,
        ),
    )
    .unwrap();
    let mut assets = gemdota2_assets::Assets::new(&pack, gemdota2_assets::Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let comp = pack
            .decode(req, &encoded.bundles[req.ordinal()].bytes)
            .unwrap();
        assets.publish(comp).unwrap();
    }
    let key = pack.key(link).unwrap();
    let gemdota2_assets::AssetState::Ready(decoded) = assets.get(key) else {
        panic!("decoded world missing");
    };
    assert_eq!(decoded.lighting, probe_lighting);
    assert_eq!(decoded.point_lights, world.point_lights);
    assert_eq!(decoded.fow_blockers, world.fow_blockers);
    assert_eq!(decoded.trees, world.trees);
    assert_eq!(decoded.map_frame, world.map_frame);
    assert_eq!(decoded.heightfield, world.heightfield);
}

#[test]
fn hero_demo_world_cooks_lighting_gracefully() {
    let dota = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let demo_root = dota.parent().unwrap().join("dota_addons/hero_demo");
    if !demo_root.join("maps/hero_demo_main.vpk").is_file() {
        return;
    }
    let map = Install::open(&dota)
        .unwrap()
        .overlay_at(&demo_root, "maps/hero_demo_main.vpk")
        .unwrap();
    let mut plan = Plan::new(Tier::Bc, 0);
    let world = plan
        .place_world(&map, "maps/hero_demo_main/world.vwrld_c")
        .unwrap();
    world.inspect(Tier::Bc).unwrap();
    assert!(world.cook_stats.total_placements > 0);
    assert!(
        !world.point_lights.is_empty(),
        "hero_demo_main env_deferred_light fountain lights must be cooked"
    );
    println!(
        "hero_demo: {} placements, {} chunks, {} point_lights, lighting_zones={:?}, map_frame={:?}",
        world.cook_stats.total_placements,
        world.chunks.len(),
        world.point_lights.len(),
        world.lighting.as_ref().map(|l| l.zones.len()),
        world.map_frame
    );
}

#[test]
fn heightfield_excludes_trees_and_props_on_demo_and_dota() {
    let dota = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let demo_root = dota.parent().unwrap().join("dota_addons/hero_demo");
    let cases = [
        (
            "demo",
            Install::open(&dota)
                .unwrap()
                .overlay_at(&demo_root, "maps/hero_demo_main.vpk")
                .unwrap()
                .overlay_dir(&demo_root)
                .unwrap(),
            "maps/hero_demo_main/world.vwrld_c",
        ),
        (
            "dota",
            Install::open(&dota)
                .unwrap()
                .overlay("maps/dota.vpk")
                .unwrap(),
            "maps/dota/world.vwrld_c",
        ),
    ];
    for (label, install, world_path) in cases {
        let mut plan = Plan::new(Tier::Bc, 0);
        let world = plan.place_world(&install, world_path).unwrap();
        let hf = world.heightfield.as_ref().expect("cooked heightfield");
        let sim_off = world.map_frame.expect("cooked map frame").sim_offset;
        let min_h = hf.heights.iter().copied().min().unwrap() as f64 / 65536.0;
        let max_h = hf.heights.iter().copied().max().unwrap() as f64 / 65536.0;
        assert!(
            min_h >= -4096.0 && max_h <= 1088.0,
            "{label}: heightfield range [{min_h:.1}, {max_h:.1}] out of terrain bounds"
        );

        let stride = hf.size[0] as usize;
        // Compare HeightField elevation at every ent_dota_tree XY against the tree's authored
        // base ground origin Z from the entity lump — proves tree canopies are never rasterized.
        let lumps = install.entities(world_path).unwrap();
        let mut tree_deltas = Vec::new();
        let mut max_tree_z = f64::NEG_INFINITY;
        for entity in lumps.iter().flat_map(|l| &l.entities) {
            if entity.get("classname").and_then(|v| v.as_str()) != Some("ent_dota_tree") {
                continue;
            }
            let Some(origin_val) = entity.get("origin") else {
                continue;
            };
            let coords: Vec<f64> = if let Some(arr) = origin_val.as_array() {
                arr.iter().filter_map(|v| v.as_f64()).collect()
            } else if let Some(s) = origin_val.as_str() {
                s.split_whitespace()
                    .filter_map(|t| t.parse::<f64>().ok())
                    .collect()
            } else {
                continue;
            };
            if coords.len() < 3 {
                continue;
            }
            let sx = coords[0] + f64::from(sim_off[0]);
            let sy = coords[1] + f64::from(sim_off[1]);
            let gx = (((sx - f64::from(hf.min_xy[0])) * 65536.0) / f64::from(hf.cell_q16))
                .round()
                .clamp(0.0, (hf.size[0] - 1) as f64) as usize;
            let gy = (((sy - f64::from(hf.min_xy[1])) * 65536.0) / f64::from(hf.cell_q16))
                .round()
                .clamp(0.0, (hf.size[1] - 1) as f64) as usize;
            let z = f64::from(hf.heights[gy * stride + gx]) / 65536.0;
            max_tree_z = max_tree_z.max(z);
            tree_deltas.push((z - coords[2]).abs());
        }
        assert!(!tree_deltas.is_empty());
        tree_deltas.sort_by(|a, b| a.total_cmp(b));
        let median_delta = tree_deltas[tree_deltas.len() / 2];
        let p95_delta = tree_deltas[tree_deltas.len() * 95 / 100];
        println!(
            "{label}: hf=[{min_h:.1}, {max_h:.1}] trees={} max_tree_z={max_tree_z:.1} median_abs_delta={median_delta:.1} p95_abs_delta={p95_delta:.1}",
            tree_deltas.len(),
        );
        // Before the fix, demo trees had median Z=311 (+183 above Z=128 ground) and max Z=547.
        assert!(
            median_delta <= 16.0,
            "{label}: median |HF - tree_base_z| = {median_delta:.1} exceeds ground tolerance"
        );
        if label == "demo" {
            assert!(
                max_tree_z <= 320.0,
                "demo trees spiked to {max_tree_z:.1} (expected ground Z <= 320)"
            );
        }
    }
}

#[test]
fn hero_demo_pack_cooks_minimap_overview_and_bounds() {
    use gemdota2_assets::{AssetState, Assets, Cache, Epoch};
    use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice, cook_pack};
    let dota_dir = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let mut options = CookOptions::for_map(
        dota_dir,
        MapChoice::Demo,
        HeroSelection::List(vec!["npc_dota_hero_nevermore".into()]),
    );
    options.tier = Tier::Bc;
    options.skip_mips = 1;
    options.include_all_units = false;
    options.include_audio = false;
    options.include_particles = false;
    let report = cook_pack(&options).expect("cook scoped demo pack");
    let minimap_link = report
        .match_descriptor
        .minimap
        .expect("demo pack must cook authentic hero_demo_main minimap overview");
    let frame = report
        .boot_descriptor
        .map_assets(None, report.match_descriptor.minimap)
        .and_then(|m| m.map_frame)
        .expect("demo map frame");
    // hero_demo_main.txt: pos_x=-5312, pos_y=4448, scale=8.688 -> source width/height ~8896
    // shifted by SIM_ORIGIN_SHIFT (+9216, +9216).
    assert_eq!(frame.minimap_bounds[0], -5312 + frame.sim_offset[0]);
    assert!(
        frame.minimap_bounds[2] > 8000 && frame.minimap_bounds[3] > 8000,
        "unexpected demo minimap bounds: {:?}",
        frame.minimap_bounds
    );

    let dir = std::env::temp_dir().join(format!("gemdota2_demo_minimap_{}", std::process::id()));
    if let Err(err) = std::fs::remove_dir_all(&dir)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        panic!("clear temp dir: {err}");
    }
    let cache = Cache::new(&dir);
    cache.store_encoded(&report.cooked.store).unwrap();
    let pack = cache.open_current().unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(minimap_link).expect("demo minimap key");
    for r in pack.requests(assets.epoch()) {
        let comp = cache.load(&pack, r).unwrap();
        assets.publish(comp).unwrap();
    }
    let AssetState::Ready(tex) = assets.get(key) else {
        panic!("demo minimap texture not ready");
    };
    let [w, h] = tex.extent();
    assert!(
        w >= 256 && h >= 256,
        "demo minimap texture too small: {w}x{h}"
    );
    let match_desc = assets
        .match_descriptor(&pack)
        .expect("match descriptor resident");
    assert_eq!(match_desc.minimap, Some(minimap_link));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn pack_v13_cooked_fields_roundtrip() {
    use gemdota2_assets::{AssetState, Assets, Cache, Epoch, MapFrame, ShopTab};
    use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice, cook_pack};
    let dota_dir = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let mut options = CookOptions::for_map(
        dota_dir,
        MapChoice::Dota,
        HeroSelection::List(vec![
            "npc_dota_hero_axe".into(),
            "npc_dota_hero_pudge".into(),
        ]),
    );
    options.tier = Tier::Bc;
    options.skip_mips = 1;
    options.include_all_units = false;
    options.include_audio = false;
    options.include_particles = false;
    let report = cook_pack(&options).expect("cook scoped Pack v13");

    let dir = std::env::temp_dir().join(format!(
        "gemdota2_pack_v13_roundtrip_{}",
        std::process::id()
    ));
    if let Err(err) = std::fs::remove_dir_all(&dir)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        panic!("clear temp pack dir {}: {err}", dir.display());
    }
    let cache = Cache::new(&dir);
    cache
        .store_encoded(&report.cooked.store)
        .expect("store pack v13");
    let pack = cache.open_current().expect("open pack v13");

    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let comp = cache.load(&pack, req).expect("load bundle");
        assets.publish(comp).expect("publish bundle");
    }
    let boot_desc = assets
        .boot_descriptor(&pack)
        .expect("boot descriptor resident");
    let match_desc = assets
        .match_descriptor(&pack)
        .expect("match descriptor resident");

    // 1. MapFrame cooked identically in BootDescriptor & World.
    let expected_frame = MapFrame {
        sim_offset: [9216, 9216],
        world_bounds: [-256, -256, 18944, 18944],
        fog_bounds: [-256, -256, 18944, 18944],
        minimap_bounds: [-256, -256, 18944, 18944],
    };
    let primary_map = boot_desc
        .map_assets(None, match_desc.minimap)
        .expect("primary map assets");
    assert_eq!(primary_map.map_frame, Some(expected_frame));
    let world_link = primary_map.world;
    let AssetState::Ready(world) = assets.get(pack.key(world_link).expect("world key")) else {
        panic!("world not resident");
    };
    assert_eq!(world.map_frame, Some(expected_frame));

    // 2. HeightField cooked as fixed-point i32 Q16.16 grid.
    let hf = world.heightfield.as_ref().expect("cooked heightfield");
    assert_eq!(hf.size, [129, 129]);
    assert_eq!(hf.min_xy, [-256, -256]);
    assert!(hf.cell_q16 > 0);
    assert_eq!(hf.heights.len(), 129 * 129);
    let min_z = *hf.heights.iter().min().unwrap() as f32 / 65536.0;
    let max_z = *hf.heights.iter().max().unwrap() as f32 / 65536.0;
    assert!(
        min_z < 128.0 && max_z > 200.0,
        "expected Dota river..high-ground span, got [{min_z}, {max_z}]"
    );

    // 3. Pre-linearized WorldLighting (unit direction vectors + linear RGB colors).
    let lighting = world.lighting.as_ref().expect("cooked WorldLighting");
    assert!(lighting.zones.len() >= 2);
    for zone in &lighting.zones {
        for shade in [zone.day, zone.night] {
            for dir in [
                shade.sun_direction,
                shade.ambient_direction,
                shade.specular_direction,
            ] {
                let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
                assert!(
                    (len - 1.0).abs() < 1e-4,
                    "expected unit light vector, got {dir:?} (len={len})"
                );
            }
            for color in [
                shade.sun,
                shade.ambient,
                shade.shade,
                shade.ground,
                shade.specular,
                shade.fog,
                shade.sky_tint,
                shade.veil_tint,
            ] {
                assert!(color.iter().all(|c| c.is_finite() && *c >= 0.0));
            }
        }
        assert!(zone.day.sun_direction[2] > 0.8);
    }
    assert_ne!(lighting.zones[0].day.sun, lighting.zones[0].night.sun);

    // 4. ShopCatalog (categories, tabs, ItemIds).
    assert!(
        match_desc
            .shop_catalog
            .categories
            .iter()
            .any(|c| c.tab == ShopTab::Basic)
    );
    assert!(
        match_desc
            .shop_catalog
            .categories
            .iter()
            .any(|c| c.tab == ShopTab::Upgrades)
    );
    assert!(
        match_desc
            .shop_catalog
            .categories
            .iter()
            .flat_map(|c| &c.items)
            .any(|i| i.key == "item_sheepstick" && i.item_id == 260)
    );
    assert!(
        match_desc
            .shop_catalog
            .categories
            .iter()
            .flat_map(|c| &c.items)
            .any(|i| i.key == "item_tpscroll")
    );

    // 5. Split HUD art (minimap, hero portraits in boot, abilities/items in match_core).
    let minimap_link = match_desc.minimap.expect("cooked minimap link");
    assert!(matches!(
        assets.get(pack.key(minimap_link).expect("minimap key")),
        AssetState::Ready(_)
    ));
    assert!(boot_desc.hero_art.len() >= 2);
    for h in &boot_desc.hero_art {
        for link in [h.portrait, h.selection_portrait, h.minimap_icon]
            .into_iter()
            .flatten()
        {
            assert!(matches!(
                assets.get(pack.key(link).expect("hero art key")),
                AssetState::Ready(_)
            ));
        }
    }
    assert!(!match_desc.ability_icons.is_empty());
    assert!(!match_desc.item_icons.is_empty());

    // 6. DefaultKeymap (cfg/dotakeys.lst templates + derived bindings).
    assert_eq!(boot_desc.default_keymap.default_template, "ARROW");
    let arrow = boot_desc
        .default_keymap
        .template(&boot_desc.default_keymap.default_template)
        .expect("default ARROW template");
    assert!(
        arrow
            .bindings
            .iter()
            .any(|b| b.chord == "Q" && b.action == "AbilityPrimary1")
    );
    assert!(
        arrow
            .bindings
            .iter()
            .any(|b| b.chord == "ALT+Q" && b.action == "AbilityPrimary1AutoCast")
    );
    assert!(boot_desc.default_keymap.template("WASD").is_some());

    // 7. AbilitySpecials (including TP Scroll tooltip_channel_time & hero abilities).
    let tp_channel = match_desc
        .ability_specials
        .value("item_tpscroll", "tooltip_channel_time")
        .expect("item_tpscroll tooltip_channel_time cooked");
    assert_eq!(tp_channel, &["3".to_owned()]);
    assert!(
        match_desc
            .ability_specials
            .get("axe_berserkers_call")
            .is_some_and(|v| !v.is_empty())
    );

    // 8. Static world geometry cooks into compact WorldChunks + StaticPropGroups
    //    (zero dead raw static Model shards in world closure) while hero base models keep
    //    Model.source and wearables omit Model.source.
    assert!(
        !world.chunks.is_empty(),
        "cooked world must emit WorldChunks"
    );
    assert!(
        !world.prop_groups.is_empty(),
        "cooked world must emit instanced StaticPropGroups"
    );
    assert!(
        world.water_z.is_some_and(|z| (z - 16.0).abs() < 1.0),
        "expected Dota river water_z near 16.0, got {:?}",
        world.water_z
    );
    let mut terrain_chunks = 0usize;
    let mut static_chunks = 0usize;
    let mut max_prop_radius = 0u16;
    for &chunk_link in &world.chunks {
        let key = pack.key(chunk_link).expect("world chunk key");
        let AssetState::Ready(chunk) = assets.get(key) else {
            panic!("world chunk not resident");
        };
        assert!(chunk.byte_len() <= gemdota2_assets::MAX_WORLD_CHUNK_BYTES);
        match &chunk.vertices {
            gemdota2_assets::WorldChunkVertices::Terrain(v) => {
                assert!(!v.is_empty());
                terrain_chunks += 1;
            }
            gemdota2_assets::WorldChunkVertices::Static(v) => {
                assert!(!v.is_empty());
                static_chunks += 1;
                if chunk.priority == 2 {
                    max_prop_radius = max_prop_radius.max(chunk.radius);
                }
            }
        }
    }
    assert!(terrain_chunks > 0 && static_chunks > 0);
    assert!(
        max_prop_radius <= 8192,
        "spatial static prop chunks must stay tightly bounded (<= 8192), got {max_prop_radius}"
    );
    for group in &world.prop_groups {
        assert!(!group.parts.is_empty() && !group.instances.is_empty());
        for &part_link in &group.parts {
            let key = pack.key(part_link).expect("prop part chunk key");
            let AssetState::Ready(chunk) = assets.get(key) else {
                panic!("prop part chunk not resident");
            };
            assert!(matches!(
                chunk.vertices,
                gemdota2_assets::WorldChunkVertices::Static(_)
            ));
        }
    }

    let mut hero_base_checked = 0usize;
    let mut wearable_checked = 0usize;
    for key in pack.keys::<gemdota2_assets::Appearance>() {
        if let AssetState::Ready(app) = assets.get(key)
            && app.hero.is_some()
        {
            let AssetState::Ready(base) = assets.get(pack.key(app.base.model).unwrap()) else {
                panic!("hero base model missing");
            };
            assert!(
                base.source.is_some(),
                "hero base model {:?} must keep Model.source for animation",
                app.template
            );
            hero_base_checked += 1;
            for item in &app.equipment {
                for part in item.wearable.iter().chain(&item.additional) {
                    if let Some(wk) = pack.key(part.model)
                        && let AssetState::Ready(wm) = assets.get(wk)
                    {
                        assert!(
                            wm.source.is_none(),
                            "wearable model on {:?} must omit Model.source",
                            app.template
                        );
                        wearable_checked += 1;
                    }
                }
            }
        }
    }
    assert_eq!(hero_base_checked, 2);
    assert!(wearable_checked > 0);

    // 9. V2.1 Dota 7029 environment, LUT, bloom, clouds, height fog, reflection skybox, point lights,
    //    FoW blockers, trees, multiblend speculars, and water_generic_000_slope fog override.
    assert!(
        (lighting.bloom_scale - 20.0).abs() < 1e-4,
        "expected bloom_scale=20.0 from materials/dev/bloom.vmat_c, got {}",
        lighting.bloom_scale
    );
    assert!((lighting.fog_max_density - 1.0).abs() < 1e-4);
    assert!(lighting.no_reflection_fog);
    assert!((lighting.specular_power - 28.0).abs() < 1e-4);
    assert!((lighting.cloud_scale - 8000.0).abs() < 1e-4);
    assert!((lighting.cloud1_speed - 15.0).abs() < 1e-4);
    assert!((lighting.cloud2_speed - 10.0).abs() < 1e-4);
    assert!((lighting.zones[0].day.height_fog_max_z - 512.0).abs() < 1e-4);
    assert!((lighting.zones[0].day.height_fog_falloff - 0.125).abs() < 1e-4);
    assert!((lighting.zones[0].day.height_fog_exclusion_inner_radius - 1024.0).abs() < 1e-4);
    assert!((lighting.zones[0].day.height_fog_exclusion_height_bias - 128.0).abs() < 1e-4);
    assert_eq!(lighting.zones[0].day.height_fog_type, 0);
    assert!((lighting.zones[0].day.specular_independence - 0.0).abs() < 1e-5);
    assert!((lighting.zones[0].day.height_fog_density - 0.0).abs() < 1e-5);
    assert!((lighting.zones[0].night.height_fog_density - 0.1).abs() < 1e-4);
    // Scaled ambient reflects ambient_scale_day (5.0) * r_dota_shadow_ambient_light (1.5) = 7.5.
    for zone in &lighting.zones {
        for c in 0..3 {
            assert!(
                (zone.day.ambient[c] - zone.day.ambient_unscaled[c] * 7.5).abs() < 1e-3,
                "zone day ambient {} vs 7.5 * unscaled {}",
                zone.day.ambient[c],
                zone.day.ambient_unscaled[c]
            );
        }
    }
    // maps/dota has zero `color_correction` entities, matching stock Dota 2 build 7029.
    assert!(
        lighting.color_lut.is_none(),
        "maps/dota authors no color_correction entity and must not force a global LUT"
    );
    for link in [
        lighting.cloud_texture.expect("light_clouds_00.vtex"),
        lighting.fow_clouds_texture.expect("fow_clouds_01.vtex"),
        lighting.height_fog_texture0.expect("height_fog_texture0"),
        lighting.height_fog_texture1.expect("height_fog_texture1"),
        lighting
            .height_fog_opacity_map
            .expect("fog_opacity_map.vtex"),
        lighting.height_fog_flow_map.expect("fog_flow_map.vtex"),
    ] {
        let AssetState::Ready(tex) = assets.get(pack.key(link).expect("env tex key")) else {
            panic!("environment texture not resident");
        };
        assert!(!tex.srgb(), "environment mask texture must be linear data");
    }
    let sky_tex_link = world
        .sky
        .expect("world.sky resolved to dota_reflection_skybox sky_tintable_01 cubemap");
    assert!(
        (world.sky_yaw_deg - 34.9567).abs() < 0.05,
        "expected dota_reflection_skybox yaw ~34.96 deg, got {}",
        world.sky_yaw_deg
    );
    let AssetState::Ready(sky_tex) = assets.get(pack.key(sky_tex_link).expect("sky tex key"))
    else {
        panic!("sky cubemap texture not resident");
    };
    assert!(
        sky_tex.cube(),
        "dota_reflection_skybox must cook as a 6-face cubemap"
    );
    assert_eq!(sky_tex.layers(), 6);
    assert!(sky_tex.srgb(), "reflection sky cubemap must be sRGB colour");

    // Entities: active point lights (incl. Dire mid brazier), 393 FoW blockers, 2405 trees.
    assert!(world.point_lights.len() >= 333);
    assert!(
        world.point_lights.iter().any(|l| {
            (l.origin[0] - 1130.95).abs() < 2.0
                && (l.origin[1] - 289.04).abs() < 2.0
                && (l.origin[2] - 256.0).abs() < 2.0
                && (l.radius - 360.0).abs() < 1.0
                && (0.0..=1.0).contains(&l.start_falloff)
                && l.color[0] > l.color[1]
        }),
        "Dire mid brazier point light missing"
    );
    assert_eq!(world.fow_blockers.len(), 393);
    assert_eq!(world.trees.len(), 2405);

    // Cooked multiblend specular maps and water_generic_000_slope fog override parameters.
    let mut multiblend_total = 0usize;
    let mut multiblend_with_spec = 0usize;
    let mut found_slope_water = false;
    for key in pack.keys::<gemdota2_assets::Material>() {
        let AssetState::Ready(mat) = assets.get(key) else {
            continue;
        };
        let shader = mat.shader.trim_end_matches(".vfx");
        if shader == "multiblend" {
            multiblend_total += 1;
            let mut has_spec = false;
            for p in &mat.parameters {
                if p.name.starts_with("g_tSpecular")
                    && let gemdota2_assets::material::Value::Texture(link) = p.value
                {
                    has_spec = true;
                    let AssetState::Ready(tex) = assets.get(pack.key(link).expect("spec tex key"))
                    else {
                        panic!("multiblend specular texture not resident");
                    };
                    assert!(
                        tex.srgb(),
                        "Dota 7029 multiblend {} must cook as sRGB (SrgbRead=true)",
                        p.name
                    );
                }
            }
            if has_spec {
                multiblend_with_spec += 1;
            }
        } else if shader == "global_lit_simple" {
            for p in &mat.parameters {
                if p.name == "g_tSpecular"
                    && let gemdota2_assets::material::Value::Texture(link) = p.value
                {
                    let AssetState::Ready(tex) = assets.get(pack.key(link).expect("spec tex key"))
                    else {
                        panic!("global_lit_simple specular texture not resident");
                    };
                    assert!(
                        tex.srgb(),
                        "Dota 7029 global_lit_simple g_tSpecular must cook as sRGB (SrgbRead=true)"
                    );
                }
            }
        } else if shader == "water_dota" {
            let force_override = mat.parameters.iter().any(|p| {
                p.name == "F_FORCE_FOG_OVERRIDE"
                    && matches!(p.value, gemdota2_assets::material::Value::Int(1))
            });
            if force_override {
                let min_v = mat
                    .parameters
                    .iter()
                    .find_map(|p| match (&*p.name, &p.value) {
                        ("g_flForceFogOverrideMin", gemdota2_assets::material::Value::Float(v)) => {
                            Some(*v)
                        }
                        _ => None,
                    });
                let max_v = mat
                    .parameters
                    .iter()
                    .find_map(|p| match (&*p.name, &p.value) {
                        ("g_flForceFogOverrideMax", gemdota2_assets::material::Value::Float(v)) => {
                            Some(*v)
                        }
                        _ => None,
                    });
                assert!(min_v.is_some_and(|v| (v - 0.275).abs() < 1e-4));
                assert!(max_v.is_some_and(|v| (v - 0.30).abs() < 1e-4));
                found_slope_water = true;
            }
        }
    }
    assert!(multiblend_total >= 11 && multiblend_with_spec == multiblend_total);
    assert!(
        found_slope_water,
        "water_generic_000_slope fog override missing"
    );

    std::fs::remove_dir_all(&dir).expect("cleanup temp pack dir");
}
