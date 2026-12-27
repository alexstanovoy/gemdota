use gemdota2_assets::{AssetState, Assets, Epoch, HeroId, Pack, Selection, Tier, texture::Class};
use gemdota2_cooker::Plan;
use heatel::model::ModelRig;

#[test]
fn default_weapons_styles_and_personas_follow_the_item_registry() {
    let install = super::install();
    let templates = super::catalog();
    let cosmetics = super::cosmetics();
    let hero = |id| templates.hero(HeroId::new(id).unwrap()).unwrap();
    let mut plan = Plan::new(Tier::Bc, 0);
    let weapon = |id| Selection::new(id, 0).unwrap();
    let axe = hero(2);
    let ordinary = cosmetics.assemble(install, axe, &[], &mut plan).unwrap();
    let blade = ordinary
        .equipment
        .iter()
        .find(|part| part.slot == "weapon")
        .unwrap();
    assert_eq!(blade.selection, weapon(2));
    let part = blade.wearable.as_ref().unwrap();
    let expected = install
        .resource("models/heroes/axe/axe_weapon.vmdl", |r| {
            Ok(ModelRig::read(r)?)
        })
        .unwrap();
    let base = install
        .resource("models/heroes/axe/axe.vmdl", |r| Ok(ModelRig::read(r)?))
        .unwrap();
    assert_eq!(
        part.bone_merge
            .iter()
            .map(|i| i.map(usize::from))
            .collect::<Vec<_>>(),
        expected.bone_merge_map(&base)
    );
    let portrait = ordinary.portrait.unwrap();
    assert_eq!(portrait.fov, 17.0);
    assert_eq!(portrait.position, [166.15, -166.83, 60.25]);
    let cape = Selection::new(8468, 1).unwrap();
    let styled = cosmetics
        .assemble(install, axe, &[cape], &mut plan)
        .unwrap();
    assert_eq!(
        styled
            .equipment
            .iter()
            .find(|v| v.selection == cape)
            .unwrap()
            .wearable
            .as_ref()
            .unwrap()
            .skin,
        1
    );
    let alternate = plan
        .particle(
            "particles/econ/items/axe/axe_cinder/axe_cinder_ambient_alt.vpcf",
            Class::Hero,
        )
        .unwrap();
    let default = plan
        .particle(
            "particles/econ/items/axe/axe_cinder/axe_cinder_ambient.vpcf",
            Class::Hero,
        )
        .unwrap();
    assert!(styled.changes.iter().any(|v| v.particle == Some(alternate)));
    assert!(!styled.changes.iter().any(|v| v.particle == Some(default)));
    let persona = cosmetics
        .assemble(install, axe, &[weapon(31367)], &mut plan)
        .unwrap();
    assert_eq!(
        persona.base.model,
        plan.model(
            "models/items/axe/axe_carnival/axe_carnival_base.vmdl",
            Class::Hero
        )
        .unwrap()
    );
    assert!(persona.equipment.iter().any(|v| v.selection == weapon(896)));
    assert!(!persona.equipment.iter().any(|v| v.selection == weapon(2)));
    let swapped = cosmetics
        .assemble(install, axe, &[weapon(12964)], &mut plan)
        .unwrap();
    assert_eq!(swapped.scale.q16(), 67502);
    assert!(
        swapped
            .changes
            .iter()
            .any(|m| m.kind == "activity" && m.modifier == "ti9")
    );
    assert!(
        cosmetics
            .assemble(install, axe, &[weapon(47)], &mut plan)
            .is_err()
    );
    let mut plan = Plan::new(Tier::Bc, 0);
    let void = cosmetics
        .assemble(install, hero(41), &[], &mut plan)
        .unwrap();
    assert_eq!(
        void.equipment
            .iter()
            .map(|e| e.selection.id())
            .collect::<Vec<_>>(),
        [15, 90, 91, 92, 93]
    );
    let root = plan.appearance(void).unwrap();
    let cook = plan.cook(install, [1; 32]).unwrap();
    assert!(cook.missing.is_empty(), "{:?}", cook.missing);
    let pack = Pack::open(&cook.store.manifest, cook.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(root).unwrap();
    for req in pack.closure(key, assets.epoch()).unwrap() {
        assets
            .publish(
                pack.decode(req, &cook.store.bundles[req.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(appearance) = assets.get(key) else {
        panic!("missing loadout")
    };
    // ModelScale 0.9, drawn 1.12 times as large.
    assert_eq!(appearance.scale.q16(), 66060);
    assert_eq!(assets.census().pending, 0);
}

#[test]
fn observer_and_sentry_wards_cook_distinct_skins_and_ambient_wearables() {
    let install = super::install();
    let catalog = super::catalog();
    let cosmetics = super::cosmetics();
    let mut plan = Plan::new(Tier::Bc, 0);

    let observer_tpl = catalog
        .named("npc_dota_observer_wards")
        .expect("observer ward template");
    let sentry_tpl = catalog
        .named("npc_dota_sentry_wards")
        .expect("sentry ward template");
    assert_eq!(observer_tpl.skin, 0);
    assert_eq!(sentry_tpl.skin, 1);
    assert_eq!(observer_tpl.wearables, vec![7555]);
    assert_eq!(sentry_tpl.wearables, vec![7556]);

    let observer = cosmetics
        .assemble(install, observer_tpl, &[], &mut plan)
        .expect("assemble observer ward");
    let sentry = cosmetics
        .assemble(install, sentry_tpl, &[], &mut plan)
        .expect("assemble sentry ward");
    assert_eq!(observer.base.model, sentry.base.model);
    assert_eq!(observer.base.skin, 0);
    assert_eq!(sentry.base.skin, 1);
    let observer_fx: Vec<&str> = observer
        .worn_effects
        .iter()
        .map(|e| e.system.path.as_str())
        .collect();
    let sentry_fx: Vec<&str> = sentry
        .worn_effects
        .iter()
        .map(|e| e.system.path.as_str())
        .collect();
    assert_eq!(observer_fx, vec!["particles/items2_fx/ward.vpcf"]);
    assert_eq!(sentry_fx, vec!["particles/items2_fx/ward_true_sight.vpcf"]);

    // Verify both skin 0 and skin 1 materials actually cook into the shared ward model.
    let obs_root = plan.appearance(observer).expect("obs appearance");
    let sen_root = plan.appearance(sentry).expect("sen appearance");
    let cook = plan.cook(install, [2; 32]).expect("cook wards");
    assert!(cook.missing.is_empty(), "{:?}", cook.missing);
    let pack = Pack::open(&cook.store.manifest, cook.identity).expect("open ward pack");
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let mut published = std::collections::BTreeSet::new();
    for root in [obs_root, sen_root] {
        let key = pack.key(root).expect("ward appearance key");
        for req in pack.closure(key, assets.epoch()).expect("ward closure") {
            if !published.insert(req.ordinal()) {
                continue;
            }
            assets
                .publish(
                    pack.decode(req, &cook.store.bundles[req.ordinal()].bytes)
                        .expect("decode ward bundle"),
                )
                .expect("publish ward bundle");
        }
    }
    let AssetState::Ready(obs_app) = assets.get(pack.key(obs_root).unwrap()) else {
        panic!("missing observer appearance");
    };
    let AssetState::Ready(sen_app) = assets.get(pack.key(sen_root).unwrap()) else {
        panic!("missing sentry appearance");
    };
    let AssetState::Ready(ward_model) = assets.get(pack.key(obs_app.base.model).unwrap()) else {
        panic!("missing shared ward model");
    };
    assert!(
        ward_model.skins.len() >= 2
            && !ward_model.skins[0].materials.is_empty()
            && !ward_model.skins[1].materials.is_empty()
            && ward_model.skins[0].materials != ward_model.skins[1].materials,
        "shared default_ward.vmdl must cook distinct materials for skin 0 and skin 1"
    );
    assert_eq!(obs_app.base.skin, 0);
    assert_eq!(sen_app.base.skin, 1);

    // Numbered non-hero variants also pick up their declared default wearable ambient effect.
    let mut variant_plan = Plan::new(Tier::Bc, 0);
    let ward1_tpl = catalog
        .named("npc_dota_shadow_shaman_ward_1")
        .expect("shadow shaman ward 1");
    let ward1 = cosmetics
        .assemble(install, ward1_tpl, &[], &mut variant_plan)
        .expect("assemble shadow shaman ward 1");
    assert!(
        ward1.worn_effects.iter().any(|e| {
            e.system.path
                == "particles/units/heroes/hero_shadowshaman/shadowshaman_ward_ambient.vpcf"
        }),
        "numbered non-hero unit should receive its npc_units.txt wearable ambient effect"
    );

    // Undying Tombstone and Pugna Nether Ward each carry exactly one ambient FX via wearables.
    for (unit_name, expected_fx) in [
        (
            "npc_dota_unit_tombstone4",
            "particles/units/heroes/hero_undying/undying_tombstone_ambient.vpcf",
        ),
        (
            "npc_dota_pugna_nether_ward",
            "particles/units/heroes/hero_pugna/pugna_ward_ambient.vpcf",
        ),
    ] {
        let tpl = catalog.named(unit_name).expect("unit template");
        let assembled = cosmetics
            .assemble(install, tpl, &[], &mut variant_plan)
            .expect("assemble summon");
        let fx: Vec<&str> = assembled
            .worn_effects
            .iter()
            .map(|e| e.system.path.as_str())
            .collect();
        assert_eq!(fx, vec![expected_fx], "{unit_name} wearable ambient FX");
    }
}

#[test]
fn scoped_pack_cooks_hidden_objective_channel_icons() {
    let mut opts = gemdota2_cooker::CookOptions::for_map(
        super::dota_dir(),
        gemdota2_cooker::MapChoice::Dota,
        gemdota2_cooker::HeroSelection::List(vec!["npc_dota_hero_sven".to_owned()]),
    );
    opts.include_world = false;
    opts.include_audio = false;
    opts.include_all_units = false;
    opts.include_particles = false;
    opts.skip_mips = 1;
    let report = gemdota2_cooker::cook_pack(&opts).expect("cook scoped 1-hero pack");
    let cooked_ids: std::collections::BTreeSet<u16> = report
        .match_descriptor
        .ability_icons
        .iter()
        .map(|icon| icon.id)
        .collect();
    for key in [
        "ability_capture",
        "ability_lamp_use",
        "twin_gate_portal_warp",
    ] {
        let ab_id = dotaoss_proto::AbilityId::from_key(key).expect("objective ability id");
        assert!(
            cooked_ids.contains(&ab_id.0),
            "scoped pack must cook objective channel icon for {key} ({ab_id:?})"
        );
    }
}
