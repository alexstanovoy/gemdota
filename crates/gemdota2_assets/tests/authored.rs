#![cfg(all(feature = "cook", not(target_arch = "wasm32")))]

use gemdota2_assets::cook::Install;
use heatel::kv3::Value;

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).map_or(&[], Value::slice)
}

#[test]
fn pudge_second_lod_has_more_default_triangles() {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    install
        .resource("models/heroes/pudge/pudge.vmdl", |resource| {
            let data = resource.data().unwrap()?;
            let ctrl = resource.kv3(b"CTRL").unwrap()?.root;
            let defaults = data
                .get("m_nDefaultMeshGroupMask")
                .unwrap()
                .as_u64()
                .unwrap();
            let mut triangles = [0; 2];
            for (i, mesh) in rows(&ctrl, "embedded_meshes").iter().enumerate() {
                let index = mesh
                    .get("m_nMeshIndex")
                    .or_else(|| mesh.get("mesh_index"))
                    .and_then(Value::as_usize)
                    .unwrap_or(i);
                let lods = rows(&data, "m_refLODGroupMasks")[index].as_u64().unwrap();
                let group = rows(&data, "m_refMeshGroupMasks")[index].as_u64().unwrap();
                let block = mesh
                    .get("m_nDataBlock")
                    .or_else(|| mesh.get("data_block"))
                    .unwrap()
                    .as_usize()
                    .unwrap();
                let mdat = heatel::kv3::decode(resource.bytes(&resource.blocks()[block])?)?.root;
                if group != 0 && group & defaults == 0 {
                    continue;
                }
                for call in rows(&mdat, "m_sceneObjects")
                    .iter()
                    .flat_map(|s| rows(s, "m_drawCalls"))
                {
                    let count = call.get("m_nIndexCount").unwrap().as_u64().unwrap();
                    for (bit, total) in triangles.iter_mut().enumerate() {
                        if lods & (1 << bit) != 0 {
                            *total += count / 3;
                        }
                    }
                }
            }
            assert_eq!(triangles, [2242, 3574]);
            Ok(())
        })
        .unwrap();
}
