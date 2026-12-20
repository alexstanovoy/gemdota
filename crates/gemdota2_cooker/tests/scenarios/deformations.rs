use gemdota2_assets::{AssetState, Assets, Epoch, Pack, Tier, texture::Class};
use gemdota2_cooker::Plan;
use heatel::kv3::Value;

#[test]
fn pudge_sparse_face_and_cloth_match_the_original_blocks_after_loading() {
    let install = super::install();
    let mut plan = Plan::new(Tier::Bc, 0);
    let path = "models/heroes/pudge/pudge.vmdl";
    let link = plan.model(path, Class::Hero).unwrap();
    let cooked = plan.cook(install, [0; 32]).unwrap();
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(link).unwrap();
    for req in pack.closure(key, assets.epoch()).unwrap() {
        assets
            .publish(
                pack.decode(req, &cooked.store.bundles[req.ordinal()].bytes)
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

#[test]
fn multiway_morph_rules_are_declared_by_the_pedestal_mesh() {
    let game = super::install();
    let path = "models/items/windrunner/windrunner_arcana/wr_arcana_pedestal.vmdl";
    let model = gemdota2_cooker::model(game, path, Class::World).unwrap();
    let face = model.meshes.iter().find_map(|m| m.face.as_ref()).unwrap();
    assert_eq!((face.rules.len(), face.controllers.len()), (121, 2));
    use gemdota2_assets::deform::Op;
    assert_eq!(
        face.rules[0].ops,
        [
            Op::Constant(-1.),
            Op::Constant(-1.),
            Op::Constant(0.),
            Op::Constant(f32::from_bits(1007191843)),
            Op::Constant(0.),
            Op::NWay(1)
        ]
    );
    game.resource(path, |r| {
        let data = r.kv3(b"MRPH").unwrap()?.root;
        let rules = data.get("m_FlexRules").unwrap().slice();
        for (stored, source) in face.rules.iter().zip(rules) {
            assert_eq!(
                Some(usize::from(stored.flex)),
                source.get("m_nFlex").and_then(Value::as_usize)
            );
            let ops = source.get("m_FlexOps").unwrap().slice();
            assert_eq!(ops.len(), stored.ops.len());
            for (input, op) in ops.iter().zip(&stored.ops) {
                let bits = input.get("m_Data").unwrap().as_i64().unwrap();
                match input.get("m_OpCode").unwrap().as_str().unwrap() {
                    "FLEX_OP_CONST" => assert_eq!(*op, Op::Constant(f32::from_bits(bits as u32))),
                    "FLEX_OP_NWAY" => assert_eq!(*op, Op::NWay(bits as u16)),
                    other => panic!("unexpected operator {other}"),
                }
            }
        }
        Ok(())
    })
    .unwrap();
}
