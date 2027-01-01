use gemdota_assets::{AssetState, Assets, Epoch, Link, Material, Pack, Tier, texture::Class};
use gemdota_cooker::{Cooked, Plan};

fn cook(path: &str) -> (Link<Material>, Cooked) {
    let mut plan = Plan::new(Tier::Bc, 0);
    let root = plan.material(path, Class::Hero).unwrap();
    (root, plan.cook(super::install(), [1; 32]).unwrap())
}

/// A material and the textures it names, all of them loaded.
fn load(root: Link<Material>, cooked: &Cooked) -> (Pack, Assets) {
    let store = cooked.complete().expect("all of it is in the install");
    let pack = Pack::open(&store.manifest, cooked.identity).unwrap();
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

#[test]
fn a_pack_with_a_surface_whose_colours_the_install_lacks_is_refused_by_their_name() {
    let folder = "materials/models/items/medusa/medusa_ti10_immortal_tail";
    let (_, cooked) = cook(&format!("{folder}/medusa_ti10_immortal_snakeheads.vmat"));
    let lacks = format!("{folder}/medusa_ti10_immortal_tail_snakeheads_color_psd_7d442a3b.vtex_c");
    assert_eq!(cooked.missing, std::slice::from_ref(&lacks));
    let refused = cooked.complete().expect_err("no colours").to_string();
    assert_eq!(
        refused,
        format!("assets that the pack needs and the install lacks: 1, first of them [{lacks:?}]")
    );
}

#[test]
fn ice_and_scrolling_materials_cook_srgb_slots_as_colour() {
    let check = |path: &str, expected_shader: &str, slots: &[(&str, bool)]| {
        let (root, cooked) = cook(path);
        let (pack, assets) = load(root, &cooked);
        let AssetState::Ready(material) = assets.surface(&pack, pack.key(root).unwrap()) else {
            panic!("missing surface {path}");
        };
        assert_eq!(material.shader, expected_shader);
        for &(slot, want_srgb) in slots {
            let link = material
                .texture(slot)
                .unwrap_or_else(|| panic!("{path}: missing texture slot {slot}"));
            let AssetState::Ready(texture) = assets.get(pack.key(link).unwrap()) else {
                panic!("{path}: missing texture for {slot}");
            };
            assert_eq!(
                texture.srgb(),
                want_srgb,
                "{path} slot {slot}: expected srgb={want_srgb}, got {}",
                texture.srgb()
            );
        }
    };

    check(
        "materials/models/blob/pedestal_ice_surface.vmat",
        "ice_surface_dota.vfx",
        &[
            ("g_tColorTranslucency", true),
            ("g_tEnvironmentMap", true),
            ("g_tNormalSpecularMask", false),
        ],
    );
    check(
        "materials/models/effects/dust_00.vmat",
        "global_lit_simple.vfx",
        &[("g_tColor", true), ("g_tScrollSpeed", true)],
    );
}
