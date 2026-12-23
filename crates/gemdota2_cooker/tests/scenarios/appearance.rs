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
