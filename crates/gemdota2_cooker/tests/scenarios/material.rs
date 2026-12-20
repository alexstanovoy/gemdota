use gemdota2_assets::{AssetState, Assets, Epoch, Pack, Tier, texture::Class};
use gemdota2_cooker::Plan;

#[test]
fn axe_material_loads_the_shader_and_its_actual_texture_graph() {
    let install = super::install();
    let mut plan = Plan::new(Tier::Bc, 0);
    let root = plan
        .material(
            "materials/models/heroes/axe/axe_body_color.vmat",
            Class::Hero,
        )
        .unwrap();
    let identity = plan.identity(install, [1; 32]);
    let cooked = plan.cook(install, [1; 32]).unwrap();
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.store.manifest, identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(7));
    let key = pack.key(root).unwrap();
    let requests = pack.closure(key, assets.epoch()).unwrap();
    for request in requests.into_iter().rev() {
        assets
            .publish(
                pack.decode(request, &cooked.store.bundles[request.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(material) = assets.surface(&pack, key) else {
        panic!("missing surface");
    };
    assert_eq!(material.shader, "hero.vfx");
    let colour = material.texture("g_tColor").unwrap();
    let AssetState::Ready(colour) = assets.get(pack.key(colour).unwrap()) else {
        panic!("missing colour");
    };
    assert_eq!(colour.extent(), [512, 256]);
    assert_eq!(assets.census().pending, 0);
}
