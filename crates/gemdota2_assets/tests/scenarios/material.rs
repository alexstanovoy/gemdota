use gemdota2_assets::{
    AssetState, Assets, Epoch, Error, Identity, Link, Material, MissingReason, Pack, Texture, Tier,
    Writer,
    material::{Parameter, Value},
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
    let identity = Identity::new([9; 32], [0; 32], [1; 32], Tier::Bc);
    let make = || {
        let mut writer = Writer::new(identity, 4096).unwrap();
        writer.insert(key, &material).unwrap();
        writer
    };
    assert!(matches!(make().finish(), Err(Error::Dependency)));
    let mut writer = make();
    writer.missing(link).unwrap();
    let encoded = writer.finish().unwrap();
    let pack = Pack::open(&encoded.manifest, identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(key).unwrap();
    let request = pack.request(key, assets.epoch()).unwrap();
    assets
        .publish(pack.decode(request, &encoded.bundles[0].bytes).unwrap())
        .unwrap();
    assert!(matches!(assets.get(key), AssetState::Ready(_)));
    assert!(matches!(
        assets.surface(&pack, key),
        AssetState::Missing(MissingReason::Absent)
    ));
    assert_eq!(assets.census().missing_textures, 1);
}
