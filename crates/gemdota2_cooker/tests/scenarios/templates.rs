use gemdota2_assets::{HeroId, texture::Class};
use gemdota2_cooker::{Catalog, Install, model};
use std::collections::BTreeSet;

#[test]
fn enabled_heroes_and_unit_templates_resolve_declared_scales_models_and_rigs() {
    let install = super::install();
    let templates = super::catalog();
    assert_eq!(templates.iter().filter(|v| v.hero.is_some()).count(), 128);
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
    assert_eq!(paths.len(), 197);
    let mut failures = Vec::new();
    for path in paths {
        match model(install, path, Class::World) {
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

#[test]
fn older_and_current_phys_partitions_survive_pack_loading() {
    use gemdota2_assets::{AssetState, Assets, Epoch, Pack, Tier};
    use gemdota2_cooker::Plan;
    let install = super::install();
    let mut plan = Plan::new(Tier::Bc, 2);
    let models = [
        "models/creeps/neutral_creeps/n_creep_beast/n_creep_beast.vmdl",
        "models/heroes/pudge/pudge.vmdl",
    ]
    .map(|path| {
        let authored = install
            .resource(path, |r| {
                let block = r.kv3(b"PHYS").unwrap()?;
                Ok(block
                    .root
                    .get("m_pFeModel")
                    .unwrap()
                    .get("m_nFirstPositionDrivenNode")
                    .map(|v| v.as_usize().unwrap()))
            })
            .unwrap();
        (plan.model(path, Class::World).unwrap(), authored)
    });
    assert!(models[0].1.is_none());
    assert!(models[1].1.is_some());
    let cooked = plan.cook(install, [3; 32]).unwrap();
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for request in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(request, &cooked.store.bundles[request.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    for (link, authored) in models {
        let AssetState::Ready(model) = assets.get(pack.key(link).unwrap()) else {
            panic!("model missing")
        };
        assert_eq!(
            model
                .cloth
                .as_ref()
                .unwrap()
                .first_position_driven
                .map(usize::from),
            authored
        );
    }
}
