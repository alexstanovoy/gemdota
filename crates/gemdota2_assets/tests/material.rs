#![cfg(all(feature = "cook", not(target_arch = "wasm32")))]
use gemdota2_assets::{
    AssetState, Assets, Epoch, Error, Identity, Link, Material, MissingReason, Pack, Texture, Tier,
    Writer,
    cook::{Install, Plan},
    material::{Parameter, Value},
    texture::Class,
};

#[test]
fn missing_texture_removes_the_surface_and_counts_once() {
    let link = Link::<Texture>::from_digest([7; 16]);
    let key = Link::<Material>::from_digest([3; 16]);
    let material = Material {
        shader: "hero.vfx".into(),
        parameters: vec![Parameter {
            name: "g_tColor".into(),
            value: Value::Texture(link),
        }],
        attributes: vec![],
        render_attributes: vec![],
    };
    let identity = Identity::new([0; 32], [1; 32], Tier::Bc);
    let make = || {
        let mut writer = Writer::new(identity, 4096).unwrap();
        writer.insert(key, &material).unwrap();
        writer
    };
    assert!(matches!(make().finish(), Err(Error::Dependency)));
    let mut writer = make();
    writer.missing(link).unwrap();
    let encoded = writer.finish().unwrap();
    let pack = Pack::open(&encoded.index, identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(key).unwrap();
    let request = pack.request(key, assets.epoch()).unwrap();
    assets
        .publish(pack.decode(request, &encoded.shards[0]).unwrap())
        .unwrap();
    assert!(matches!(assets.get(key), AssetState::Ready(_)));
    assert!(matches!(
        assets.surface(&pack, key),
        AssetState::Missing(MissingReason::Absent)
    ));
    assert_eq!(assets.census().missing_textures, 1);
}

#[test]
fn axe_material_loads_the_shader_and_its_actual_texture_graph() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    let mut plan = Plan::new(Tier::Bc, 0);
    let root = plan
        .material(
            "materials/models/heroes/axe/axe_body_color.vmat",
            Class::Hero,
        )
        .unwrap();
    let identity = plan.identity(&install, [1; 32]);
    let cooked = plan.cook(&install, [1; 32]).unwrap();
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.bytes.index, identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(7));
    let key = pack.key(root).unwrap();
    let requests = pack.closure(key, assets.epoch()).unwrap();
    for request in requests.into_iter().rev() {
        assets
            .publish(
                pack.decode(request, &cooked.bytes.shards[request.ordinal()])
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
