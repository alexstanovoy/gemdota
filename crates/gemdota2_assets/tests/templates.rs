#![cfg(all(feature = "cook", not(target_arch = "wasm32")))]
use gemdota2_assets::{
    HeroId,
    cook::{Catalog, Install, model},
    texture::Class,
};
use std::collections::BTreeSet;

#[test]
fn enabled_heroes_and_unit_templates_resolve_declared_scales_models_and_rigs() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    let templates = Catalog::read(&install).unwrap();
    assert_eq!(templates.iter().filter(|v| v.hero.is_some()).count(), 127);
    for (id, scale) in [
        (2, 65536),
        (14, 64225),
        (41, 58982),
        (104, 67174),
        (110, 62259),
    ] {
        let hero = templates.hero(HeroId::new(id).unwrap()).unwrap();
        assert_eq!(hero.scale.q16(), scale);
    }
    let paths = templates
        .iter()
        .filter(|v| v.hero.is_none())
        .filter_map(|v| v.model.as_deref())
        .collect::<BTreeSet<_>>();
    assert_eq!(paths.len(), 194);
    let mut failures = Vec::new();
    for path in paths {
        match model(&install, path, Class::World) {
            Ok(_) => (),
            Err(e) => failures.push((path, e)),
        }
    }
    assert!(
        failures.is_empty(),
        "{} invalid models: {:?}",
        failures.len(),
        &failures[..failures.len().min(8)]
    );
}

#[test]
fn active_map_entities_join_the_same_catalog_with_original_transforms() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap())
        .unwrap()
        .overlay("maps/dota.vpk")
        .unwrap();
    let mut templates = Catalog::default();
    let path = "maps/dota/world.vwrld_c";
    let entities = install.entities(path).unwrap();
    let source = entities.iter().flat_map(|e| &e.entities).filter(|e| {
        e.get("model")
            .and_then(heatel::kv3::Value::as_str)
            .is_some_and(|s| s.ends_with(".vmdl"))
    });
    templates.add_map(&install, path).unwrap();
    assert_eq!(templates.iter().count(), source.clone().count());
    assert_ne!(templates.iter().count(), 0);
    for (template, entity) in templates.iter().zip(source) {
        assert_eq!(
            template.model.as_deref(),
            entity.get("model").and_then(heatel::kv3::Value::as_str)
        );
        let placement = template.placement.as_ref().unwrap();
        if let Some(origin) = entity.get("origin").and_then(|v| v.f32_array::<3>()) {
            let outside = origin.iter().any(|x| !(-32768.0..32768.0).contains(x));
            assert_eq!(placement.world_origin().is_err(), outside);
        }
        assert_eq!(
            placement.class,
            entity
                .get("classname")
                .and_then(heatel::kv3::Value::as_str)
                .unwrap_or_default()
        );
    }
}
