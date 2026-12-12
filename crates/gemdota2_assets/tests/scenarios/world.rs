use gemdota2_assets::{
    Tier,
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
    let world = plan.place(&map, &authored).unwrap();
    assert_eq!(world.placements.len(), authored.geometry.placements.len());
    assert_eq!(world.grass.len(), 1);
    assert_eq!(world.particles.len(), authored.particles.len());
    let mut fragments = 0;
    for (part, source) in world.placements.iter().zip(&authored.geometry.placements) {
        assert_eq!(part.transform, source.transform);
        assert_eq!(part.tint, source.tint);
        assert_eq!(part.draw.map(|v| v as usize), source.draw_call);
        assert_eq!(part.overrides.len(), source.material_overrides.len());
        if part.draw.is_some() {
            fragments += 1;
        }
    }
    println!(
        "{} placements, {fragments} fragments, {} emitters",
        world.placements.len(),
        world.particles.len()
    );
    assert!(fragments > 0);
}
