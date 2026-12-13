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
    assert!(world.fog_bounds.is_some());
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
        "{} placements, {fragments} fragments, {with_body} entity bodies, {} emitters, {} light zones, sun_dir={:?}, spec_dir={:?}, fog_exp={}, turn_secs={}, exposure={}, fog_bounds={:?}",
        world.placements.len(),
        world.particles.len(),
        lighting.zones.len(),
        lighting.sun_dir,
        lighting.spec_dir,
        lighting.fog_exponent,
        lighting.turn_secs,
        lighting.exposure,
        world.fog_bounds,
    );
    for (i, z) in lighting.zones.iter().enumerate() {
        println!(
            "  zone[{i}] center={:?} r=[{}, {}] day_sun={:?}*{} day_sky={:?}*{} night_sun={:?}*{} veil_day=({}, {:?}) sun_angles={:?} amb_angles={:?}",
            z.center,
            z.inner,
            z.outer,
            z.day.sun,
            z.day.sun_scale,
            z.day.sky,
            z.day.sky_scale,
            z.night.sun,
            z.night.sun_scale,
            z.day.veil_darkness,
            z.day.veil_cast,
            z.sun_angles,
            z.ambient_angles,
        );
    }
    assert!(fragments > 0);
    assert!(with_body > 0);

    // Wire round-trip via Pack Writer + Pack decode verifies exact WorldLighting & body serialization.
    let mut writer = gemdota2_assets::Writer::new(
        gemdota2_assets::Identity::new([1; 32], [2; 32], Tier::Bc),
        1 << 20,
    )
    .unwrap();
    let link = gemdota2_assets::Link::<gemdota2_assets::World>::world(path).unwrap();
    // Insert only the world lighting & bounds in a minimal synthetic World to verify wire round-trip
    // without needing to insert all 17k model dependencies.
    let probe = gemdota2_assets::World {
        placements: Vec::new(),
        grass: Vec::new(),
        particles: Vec::new(),
        sky: None,
        lighting: world.lighting.clone(),
        fog_bounds: world.fog_bounds,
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
    assert_eq!(decoded.lighting, world.lighting);
    assert_eq!(decoded.fog_bounds, world.fog_bounds);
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
        "hero_demo: {} placements, lighting_zones={:?}, fog_bounds={:?}",
        world.placements.len(),
        world.lighting.as_ref().map(|l| l.zones.len()),
        world.fog_bounds
    );
}
