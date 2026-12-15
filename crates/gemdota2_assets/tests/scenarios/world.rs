use gemdota2_assets::{
    Asset, Tier,
    cook::{Install, Plan},
};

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
    assert_eq!(world.placements.len(), authored.geometry.placements.len());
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
    let mut fragments = 0;
    let mut with_body = 0;
    for (part, source) in world.placements.iter().zip(&authored.geometry.placements) {
        assert_eq!(part.transform, source.transform);
        assert_eq!(part.tint, source.tint);
        assert_eq!(part.draw.map(|v| v as usize), source.draw_call);
        assert_eq!(part.overrides.len(), source.material_overrides.len());
        if part.draw.is_some() {
            fragments += 1;
        }
        if part.body.is_some() {
            with_body += 1;
        }
    }
    println!(
        "{} placements, {fragments} fragments, {with_body} entity bodies, {} emitters, {} light zones, fog_exp={}, turn_secs={}, exposure={}, map_frame={:?}",
        world.placements.len(),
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

    // Wire round-trip via Pack Writer + Pack decode verifies exact WorldLighting, MapFrame & HeightField serialization.
    let mut writer = gemdota2_assets::Writer::new(
        gemdota2_assets::Identity::new([1; 32], [2; 32], Tier::Bc),
        1 << 20,
    )
    .unwrap();
    let link = gemdota2_assets::Link::<gemdota2_assets::World>::world(path).unwrap();
    // Insert only the world lighting, point lights, blockers, trees, map frame, and heightfield in a minimal synthetic World to verify wire round-trip
    // without needing to insert all 17k model dependencies.
    let mut probe_lighting = world.lighting.clone();
    if let Some(ref mut l) = probe_lighting {
        l.cloud_texture = None;
        l.height_fog_texture0 = None;
        l.height_fog_texture1 = None;
        l.height_fog_opacity_map = None;
    }
    let probe = gemdota2_assets::World {
        placements: Vec::new(),
        chunks: Vec::new(),
        prop_groups: Vec::new(),
        cook_stats: world.cook_stats,
        water_z: world.water_z,
        grass: Vec::new(),
        particles: Vec::new(),
        sky: None,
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
        &encoded.index,
        gemdota2_assets::Identity::new([1; 32], [2; 32], Tier::Bc),
    )
    .unwrap();
    let mut assets = gemdota2_assets::Assets::new(&pack, gemdota2_assets::Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let comp = pack.decode(req, &encoded.shards[req.ordinal()]).unwrap();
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
    assert!(!world.placements.is_empty());
    println!(
        "hero_demo: {} placements, lighting_zones={:?}, map_frame={:?}",
        world.placements.len(),
        world.lighting.as_ref().map(|l| l.zones.len()),
        world.map_frame
    );
}

#[test]
fn pack_v8_cooked_fields_roundtrip() {
    use gemdota2_assets::{
        AssetState, Assets, Cache, Epoch, MapFrame, ShopTab,
        cook::{CookOptions, HeroSelection, MapChoice, cook_pack},
    };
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
    let report = cook_pack(&options).expect("cook scoped Pack v8");

    let dir =
        std::env::temp_dir().join(format!("gemdota2_pack_v8_roundtrip_{}", std::process::id()));
    if let Err(err) = std::fs::remove_dir_all(&dir)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        panic!("clear temp pack dir {}: {err}", dir.display());
    }
    let cache = Cache::new(&dir);
    cache
        .store(report.cooked.identity, &report.cooked.bytes)
        .expect("store pack v8");
    cache
        .store_descriptor(&report.descriptor)
        .expect("store descriptor v2");
    let (desc, pack) = cache
        .open_descriptor()
        .expect("open pack v8 + descriptor v2");

    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let comp = cache.load(&pack, req).expect("load shard");
        assets.publish(comp).expect("publish shard");
    }

    // 1. MapFrame cooked identically in Descriptor & World.
    let expected_frame = MapFrame {
        sim_offset: [9216, 9216],
        world_bounds: [-256, -256, 18944, 18944],
        fog_bounds: [-256, -256, 18944, 18944],
        minimap_bounds: [-256, -256, 18944, 18944],
    };
    assert_eq!(desc.map_frame, Some(expected_frame));
    let world_link = desc.map_world.expect("cooked map_world link");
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
        desc.shop_catalog
            .categories
            .iter()
            .any(|c| c.tab == ShopTab::Basic)
    );
    assert!(
        desc.shop_catalog
            .categories
            .iter()
            .any(|c| c.tab == ShopTab::Upgrades)
    );
    assert!(
        desc.shop_catalog
            .categories
            .iter()
            .flat_map(|c| &c.items)
            .any(|i| i.key == "item_sheepstick" && i.item_id == 260)
    );
    assert!(
        desc.shop_catalog
            .categories
            .iter()
            .flat_map(|c| &c.items)
            .any(|i| i.key == "item_tpscroll")
    );

    // 5. HudArt index (minimap, heroes, abilities, items all resident in pack).
    let minimap_link = desc.hud_art.minimap.expect("cooked minimap link");
    assert!(matches!(
        assets.get(pack.key(minimap_link).expect("minimap key")),
        AssetState::Ready(_)
    ));
    assert!(desc.hud_art.heroes.len() >= 2);
    for h in &desc.hud_art.heroes {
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
    assert!(!desc.hud_art.abilities.is_empty());
    assert!(!desc.hud_art.items.is_empty());

    // 6. DefaultKeymap (cfg/dotakeys.lst templates + derived bindings).
    assert_eq!(desc.default_keymap.default_template, "ARROW");
    let arrow = desc
        .default_keymap
        .template(&desc.default_keymap.default_template)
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
    assert!(desc.default_keymap.template("WASD").is_some());

    // 7. AbilitySpecials (including TP Scroll tooltip_channel_time & hero abilities).
    let tp_channel = desc
        .ability_specials
        .value("item_tpscroll", "tooltip_channel_time")
        .expect("item_tpscroll tooltip_channel_time cooked");
    assert_eq!(tp_channel, &["3".to_owned()]);
    assert!(
        desc.ability_specials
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
            }
        }
    }
    assert!(terrain_chunks > 0 && static_chunks > 0);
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
    for placement in world.iter_placements() {
        assert!(
            pack.key(placement.model).is_none(),
            "static world placements must not pack dead raw Model shards"
        );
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

    // 9. V2.1 Dota 7029 environment, LUT, bloom, clouds, height fog, skybox, point lights,
    //    FoW blockers, trees, multiblend speculars, and water_generic_000_slope fog override.
    assert!(
        (lighting.bloom_scale - 20.0).abs() < 1e-4,
        "expected bloom_scale=20.0 from materials/dev/bloom.vmat_c, got {}",
        lighting.bloom_scale
    );
    assert!((lighting.fog_max_density - 1.0).abs() < 1e-4);
    assert!(lighting.no_reflection_fog);
    assert!((lighting.specular_power - 28.0).abs() < 1e-4);
    assert!((lighting.cloud_scale - 6500.0).abs() < 1e-4);
    assert!((lighting.cloud1_speed - 120.0).abs() < 1e-4);
    assert!((lighting.cloud2_speed - 80.0).abs() < 1e-4);
    assert!((lighting.height_fog_max_z - 512.0).abs() < 1e-4);
    assert!((lighting.height_fog_falloff - 0.125).abs() < 1e-4);
    assert!((lighting.height_fog_exclusion_inner_radius - 1024.0).abs() < 1e-4);
    assert!((lighting.height_fog_exclusion_height_bias - 128.0).abs() < 1e-4);
    assert!((lighting.zones[0].day.height_fog_density - 0.0).abs() < 1e-5);
    assert!((lighting.zones[0].night.height_fog_density - 0.1).abs() < 1e-4);
    // Unscaled ambient_unscaled differs by ambient_scale_day (5.0) from scaled ambient.
    for zone in &lighting.zones {
        for c in 0..3 {
            assert!(
                (zone.day.ambient[c] - zone.day.ambient_unscaled[c] * 5.0).abs() < 1e-3,
                "zone day ambient {} vs 5 * unscaled {}",
                zone.day.ambient[c],
                zone.day.ambient_unscaled[c]
            );
        }
    }
    let lut = lighting
        .color_lut
        .as_ref()
        .expect("cc_global.vcc 16^3 LUT cooked");
    assert_eq!(lut.len(), gemdota2_assets::COLOR_LUT_BYTES);
    let mut non_identity = 0usize;
    for b in 0..16usize {
        for g in 0..16usize {
            for r in 0..16usize {
                let idx = ((b * 16 + g) * 16 + r) * 4;
                if lut[idx] != (r * 17) as u8
                    || lut[idx + 1] != (g * 17) as u8
                    || lut[idx + 2] != (b * 17) as u8
                {
                    non_identity += 1;
                }
            }
        }
    }
    assert!(
        non_identity > 1000,
        "cc_global.vcc LUT must be meaningfully non-identity, changed={non_identity}"
    );
    for link in [
        lighting.cloud_texture.expect("light_clouds_00.vtex"),
        lighting.height_fog_texture0.expect("fow_clouds_01.vtex"),
        lighting.height_fog_texture1.expect("fow_clouds_01.vtex"),
        lighting
            .height_fog_opacity_map
            .expect("fog_opacity_map.vtex"),
    ] {
        let AssetState::Ready(tex) = assets.get(pack.key(link).expect("env tex key")) else {
            panic!("environment texture not resident");
        };
        assert!(!tex.srgb(), "environment mask texture must be linear data");
    }
    let sky_link = world.sky.expect("world.sky resolved to sky_dota_000.vmat");
    let AssetState::Ready(sky_mat) = assets.get(pack.key(sky_link).expect("sky mat key")) else {
        panic!("sky material not resident");
    };
    assert!(sky_mat.shader.contains("sky"));
    let sky_tex_link = sky_mat
        .parameters
        .iter()
        .find_map(|p| match (&*p.name, &p.value) {
            ("g_tSkyTexture", gemdota2_assets::material::Value::Texture(t)) => Some(*t),
            _ => None,
        })
        .expect("g_tSkyTexture on sky_dota_000.vmat");
    let AssetState::Ready(sky_tex) = assets.get(pack.key(sky_tex_link).expect("sky tex key"))
    else {
        panic!("sky cubemap texture not resident");
    };
    assert!(sky_tex.cube(), "sky_dota_000 must cook as a 6-face cubemap");
    assert_eq!(sky_tex.layers(), 6);
    assert!(sky_tex.srgb(), "g_tSkyTexture must be sRGB colour");

    // Entities: 333 active point lights (incl. Dire mid brazier), 393 FoW blockers, 2405 trees.
    assert_eq!(world.point_lights.len(), 333);
    assert!(
        world.point_lights.iter().any(|l| {
            (l.origin[0] - 1130.95).abs() < 2.0
                && (l.origin[1] - 289.04).abs() < 2.0
                && (l.origin[2] - 256.0).abs() < 2.0
                && (l.radius - 360.0).abs() < 1.0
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
            let has_spec = mat.parameters.iter().any(|p| {
                p.name.starts_with("g_tSpecular")
                    && matches!(p.value, gemdota2_assets::material::Value::Texture(_))
            });
            if has_spec {
                multiblend_with_spec += 1;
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
