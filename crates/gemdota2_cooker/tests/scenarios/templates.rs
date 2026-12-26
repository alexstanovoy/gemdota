use gemdota2_assets::{HeroId, texture::Class};
use gemdota2_cooker::{Catalog, Install, model};
use std::collections::BTreeSet;

#[test]
fn enabled_heroes_and_unit_templates_resolve_declared_scales_models_and_rigs() {
    let install = super::install();
    let templates = super::catalog();
    assert_eq!(templates.iter().filter(|v| v.hero.is_some()).count(), 128);
    for (id, scale) in [
        (2, 73400),
        (14, 71932),
        (41, 66060),
        (104, 75235),
        (110, 69730),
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
fn heroes_and_the_spirit_bear_are_drawn_larger_than_their_scripts_say_and_no_one_else() {
    // What `GetModelScale` of build 7029 answers, times ten thousand.
    for (name, drawn) in [
        ("npc_dota_hero_axe", 11200),
        ("npc_dota_hero_antimage", 10080),
        ("npc_dota_hero_broodmother", 10416),
        ("npc_dota_hero_spirit_breaker", 8288),
        ("npc_dota_hero_lone_druid", 8848),
        ("npc_dota_lone_druid_bear1", 8960),
        ("npc_dota_brewmaster_earth_1", 8500),
        ("npc_dota_visage_familiar1", 6600),
        ("npc_dota_creep_goodguys_melee", 9300),
        ("npc_dota_goodguys_siege", 6500),
    ] {
        let unit = super::catalog().named(name).unwrap();
        let ours = (i64::from(unit.scale.q16()) * 10_000 + 32_768) >> 16;
        assert_eq!(ours, drawn, "{name}");
    }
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

#[test]
fn scoped_pack_automatically_cooks_and_attributes_hero_summons_without_extra_templates() {
    use gemdota2_assets::{Pack, TemplateId};
    use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice, cook_pack};
    let mut opts = CookOptions::for_map(
        super::dota_dir(),
        MapChoice::Demo,
        HeroSelection::List(vec![
            "npc_dota_hero_furion".into(),
            "npc_dota_hero_lone_druid".into(),
            "npc_dota_hero_enigma".into(),
            "npc_dota_hero_shadow_shaman".into(),
            "npc_dota_hero_skeleton_king".into(),
            "npc_dota_hero_tidehunter".into(),
            "npc_dota_hero_beastmaster".into(),
        ]),
    );
    opts.include_all_units = false;
    opts.include_world = false;
    opts.include_hud = false;
    opts.include_particles = false;
    opts.include_audio = false;
    let report = cook_pack(&opts).expect("cook scoped summon pack");
    let pack = Pack::open(&report.cooked.store.manifest, report.cooked.identity)
        .expect("open cooked pack");
    for (hero_key, summon_keys) in [
        ("npc_dota_hero_furion", &["npc_dota_furion_treant"][..]),
        (
            "npc_dota_hero_lone_druid",
            &["npc_dota_lone_druid_bear1"][..],
        ),
        (
            "npc_dota_hero_enigma",
            &[
                "npc_dota_lesser_eidolon",
                "npc_dota_eidolon",
                "npc_dota_greater_eidolon",
                "npc_dota_dire_eidolon",
            ][..],
        ),
        (
            "npc_dota_hero_shadow_shaman",
            &["npc_dota_shadow_shaman_ward_1"][..],
        ),
        (
            "npc_dota_hero_skeleton_king",
            &["npc_dota_wraith_king_skeleton_warrior"][..],
        ),
        (
            "npc_dota_hero_tidehunter",
            &["npc_dota_unit_tidehunter_anchor"][..],
        ),
        (
            "npc_dota_hero_beastmaster",
            &[
                "npc_dota_beastmaster_boar",
                "npc_dota_beastmaster_hawk",
                "npc_dota_beastmaster_thunderhide",
            ][..],
        ),
    ] {
        let hero_id = dotaoss_core::hero_by_key(hero_key).expect("hero id");
        let hero_buckets: BTreeSet<_> = pack.hero_buckets(hero_id.0).iter().copied().collect();
        assert!(
            !hero_buckets.is_empty(),
            "{hero_key} must have hero buckets"
        );
        for &summon in summon_keys {
            let unit_buckets = pack.unit_buckets(TemplateId::named(summon));
            assert!(
                !unit_buckets.is_empty(),
                "summon {summon} for {hero_key} must be cooked automatically even with include_all_units=false"
            );
            assert!(
                unit_buckets.iter().all(|b| hero_buckets.contains(b)),
                "summon {summon} buckets {unit_buckets:?} must be covered by {hero_key} hero buckets {hero_buckets:?}"
            );
        }
    }
}
