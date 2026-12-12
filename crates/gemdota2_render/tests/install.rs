#![cfg(not(target_arch = "wasm32"))]

#[path = "support/install.rs"]
mod install;

use heatel::texture::{PixelFormat, TextureContent};

// Counts and texture roles read directly from the default draw lists, VMAT and
// VTEX headers of build 6997. A filename stem need not be the declared Model.
#[test]
fn declared_bodies_have_the_expected_lod_and_compressed_inputs() {
    let data = install::Install::open();
    for (name, triangles, bones) in [
        ("pudge", 2242, 46),
        ("axe", 4788, 56),
        ("faceless_void", 3796, 48),
        ("legion_commander", 3478, 87),
        ("phoenix", 3090, 48),
    ] {
        let model = data.model(name);
        assert_eq!(model.bones.len(), bones, "{name}");
        let parts = model.meshes.iter().flat_map(|m| &m.primitives);
        assert_eq!(
            parts.clone().map(|p| p.indices.len()).sum::<usize>(),
            triangles * 3,
            "{name}"
        );
        for path in parts
            .map(|p| &p.material)
            .collect::<std::collections::BTreeSet<_>>()
        {
            let mat = data.material(path);
            assert_eq!(mat.shader, "hero.vfx");
            for role in ["g_tColor", "g_tNormal", "g_tMasks1", "g_tMasks2"] {
                let (_, texture) = mat.textures.iter().find(|(key, _)| key == role).unwrap();
                let image = data.texture(texture);
                assert!(matches!(
                    image.pixel_format(),
                    PixelFormat::Bc1 | PixelFormat::Bc3
                ));
                assert_eq!(
                    image.content() == TextureContent::Normal,
                    role == "g_tNormal"
                );
            }
        }
    }
}
