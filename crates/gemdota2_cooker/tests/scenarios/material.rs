use gemdota2_assets::{AssetState, Assets, Epoch, Link, Material, Pack, Tier, texture::Class};
use gemdota2_cooker::{Cooked, Plan};

fn cook(path: &str) -> (Link<Material>, Cooked) {
    let mut plan = Plan::new(Tier::Bc, 0);
    let root = plan.material(path, Class::Hero).unwrap();
    (root, plan.cook(super::install(), [1; 32]).unwrap())
}

/// A material and the textures it names, all of them loaded.
fn load(root: Link<Material>, cooked: &Cooked) -> (Pack, Assets) {
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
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
    (pack, assets)
}

#[test]
fn axe_material_loads_the_shader_and_its_actual_texture_graph() {
    let (root, cooked) = cook("materials/models/heroes/axe/axe_body_color.vmat");
    let (pack, assets) = load(root, &cooked);
    let AssetState::Ready(material) = assets.surface(&pack, pack.key(root).unwrap()) else {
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

/// The install has never had the noise that these flowers sway by.
#[test]
fn a_surface_is_there_without_the_wind_that_the_install_lacks() {
    let (root, cooked) = cook("materials/models/props_gameplay/muerta_gravemarker_flowers.vmat");
    let (pack, assets) = load(root, &cooked);
    let AssetState::Ready(material) = assets.surface(&pack, pack.key(root).unwrap()) else {
        panic!("missing surface");
    };
    assert!(material.texture("g_tWindNoise").is_none());
    assert!(material.texture("g_tWindMask").is_some(), "it is there");
    assert!(material.texture("g_tColor").is_some());
}
