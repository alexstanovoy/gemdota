#![cfg(all(feature = "cook", not(target_arch = "wasm32")))]
use gemdota2_assets::{
    AssetState, Assets, Epoch, Pack, Tier,
    cook::{Catalog, Install, Plan, model},
    texture::Class,
};
use heatel::kv3::Value;

#[test]
fn all_authored_morph_sets_and_cloth_controllers_are_reachable() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    let catalog = Catalog::read(&install).unwrap();
    let mut faces = 0;
    let mut cloth = 0;
    let mut nodes = 0;
    let mut failures = vec![];
    for hero in catalog.iter().filter(|v| v.hero.is_some()) {
        let path = hero.model.as_ref().unwrap();
        match model(&install, path, Class::Hero) {
            Ok(model) => {
                if model.meshes.iter().any(|mesh| mesh.face.is_some()) {
                    faces += 1;
                }
                if let Some(rig) = model.cloth {
                    cloth += 1;
                    nodes += rig.bones.len();
                }
            }
            Err(error) => failures.push((path, error)),
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures: {:?}",
        failures.len(),
        &failures[..failures.len().min(5)]
    );
    assert_eq!((cloth, nodes), (99, 9362));
    assert_eq!(faces, 121);
}

#[test]
fn pudge_sparse_face_and_cloth_match_the_original_blocks_after_loading() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    let mut plan = Plan::new(Tier::Bc, 0);
    let path = "models/heroes/pudge/pudge.vmdl";
    let link = plan.model(path, Class::Hero).unwrap();
    let cooked = plan.cook(&install, [0; 32]).unwrap();
    let pack = Pack::open(&cooked.bytes.index, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(link).unwrap();
    for req in pack.closure(key, assets.epoch()).unwrap() {
        assets
            .publish(
                pack.decode(req, &cooked.bytes.shards[req.ordinal()])
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(body) = assets.get(key) else {
        panic!("model missing");
    };
    let cloth = body.cloth.as_ref().unwrap();
    let head = body.meshes.iter().find(|m| m.name == "head").unwrap();
    let face = head.face.as_ref().unwrap();
    install
        .resource(path, |resource| {
            let phys = resource.kv3(b"PHYS").unwrap()?.root;
            let rig = phys.get("m_pFeModel").unwrap();
            let node_count = rig.get("m_nNodeCount").unwrap().as_usize().unwrap();
            assert_eq!(cloth.bones.len(), node_count);
            let names = rig.get("m_CtrlName").unwrap().slice();
            for (index, bone) in cloth.bones.iter().enumerate() {
                let name = names[index].as_str().unwrap();
                assert_eq!(
                    bone.map(usize::from),
                    body.bones
                        .iter()
                        .position(|b| b.name.eq_ignore_ascii_case(name))
                );
            }
            let morph = resource.kv3(b"MRPH").unwrap()?.root;
            let raw = morph.get("m_FlexDesc").unwrap().slice();
            let descriptions = raw
                .iter()
                .map(|d| d.get("m_szFacs").and_then(Value::as_str).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(face.names, descriptions);
            assert_eq!(
                face.rules.len(),
                morph.get("m_FlexRules").unwrap().slice().len()
            );
            assert!(!face.targets.is_empty());
            for target in &face.targets {
                assert!(target.deltas.iter().all(|delta| delta.vertex < 540));
            }
            Ok(())
        })
        .unwrap();
}
