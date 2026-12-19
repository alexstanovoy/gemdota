//! Measure actual cooked bytes after a full native decode. Write the identical
//! bytes and host pins for the headless browser range reader.
use super::{Inputs, Result, boot};
use gemdota2_assets::{
    AssetState, Assets, Epoch, Model, Texture, Tier,
    web::{Budget, Manifest},
};
use gemdota2_cooker::{Cooked, install_digest};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

fn cpu_ns() -> Result<u64> {
    Ok(fs::read_to_string("/proc/thread-self/schedstat")?
        .split_whitespace()
        .next()
        .ok_or("no CPU accounting")?
        .parse()?)
}

pub(super) fn run(inputs: &Inputs, root: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let requested = std::env::args().nth(3).unwrap_or_else(|| "all".to_owned());
    if !matches!(requested.as_str(), "all" | "bc" | "etc2" | "astc") {
        return Err("unknown tier".into());
    }
    let mut hash = blake3::Hasher::new_derive_key("gemdota2 dota and core mounts v1");
    hash.update(&install_digest(root)?);
    hash.update(&install_digest(&root.join("../core"))?);
    let digest = *hash.finalize().as_bytes();
    for (name, tier) in [("bc", Tier::Bc), ("etc2", Tier::Etc2), ("astc", Tier::Astc)] {
        if requested != "all" && requested != name {
            continue;
        }
        for (label, budget) in [("boot", Budget::FIRST_FRAME), ("match", Budget::MATCH)] {
            let output = dir.join(format!("{name}-{label}"));
            let start = cpu_ns()?;
            let plan = if label == "boot" {
                boot(&inputs.game, tier)?
            } else {
                inputs.plan(tier)?
            };
            let cooked = plan.cook(&inputs.game, digest)?;
            let cpu = cpu_ns()? - start;
            println!("tier {name} workload {label} cook CPU {cpu} ns");
            evaluate(cooked, &output, budget)?;
        }
    }
    Ok(())
}

fn evaluate(cooked: Cooked, path: &Path, budget: Budget) -> Result<()> {
    let file = File::create_new(path.with_extension("gd2"))?;
    let descriptor = cooked.bytes.write_web(cooked.identity, file)?;
    let header = descriptor.encode();
    let manifest = Manifest::decode(&header, cooked.identity, budget)?;
    let mut host = File::create_new(path.with_extension("pin"))?;
    host.write_all(&cooked.identity.cooker_digest())?;
    host.write_all(&cooked.identity.install_digest())?;
    host.write_all(&cooked.identity.recipe_digest())?;
    host.write_all(&header)?;
    let start = cpu_ns()?;
    let web = manifest.open(206, &manifest.index().content_range(), &cooked.bytes.index)?;
    let pack = web.pack();
    let mut assets = Assets::new(pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let range = web.range(req)?;
        assets.publish(web.decode(
            req,
            206,
            &range.content_range(),
            &cooked.bytes.shards[req.ordinal()],
        )?)?;
    }
    let cpu = cpu_ns()? - start;
    let c = assets.census();
    println!(
        "{} B file {} B index {} ranges, native load CPU {cpu} ns, {} B raw, {} B resident, {} ready {} pending {} missing {:?}",
        manifest.byte_len(),
        manifest.index().byte_len(),
        cooked.bytes.shards.len() + 1,
        pack.raw_bytes(),
        c.resident_bytes,
        c.ready,
        c.pending,
        c.missing,
        cooked.missing
    );
    let mut sizes = [0_u64; 2];
    let mut kinds = std::collections::BTreeMap::new();
    let mut images = 0;
    for key in pack.keys::<Texture>() {
        if let AssetState::Ready(tex) = assets.get(key) {
            images += 1;
            sizes[0] += tex.levels()[0].len() as u64;
            sizes[1] += tex.gpu_bytes() as u64;
            *kinds.entry(tex.format()).or_insert(0_u64) += tex.gpu_bytes() as u64;
        }
    }
    println!(
        "{} logical textures, {} B top mips, {} B all mips {kinds:?}",
        images, sizes[0], sizes[1]
    );
    let mut models = 0;
    let mut levels = std::collections::BTreeMap::new();
    for key in pack.keys::<Model>() {
        let AssetState::Ready(model) = assets.get(key) else {
            continue;
        };
        models += 1;
        for lod in model.levels() {
            let (count, tris, geometry) = levels.entry(lod.bit()).or_insert((0_u64, 0_u64, 0_u64));
            *count += 1;
            *tris += model.triangles(lod, model.default_mask) as u64;
            for mesh in model.visible(lod, model.default_mask) {
                for buffer in &mesh.buffers {
                    *geometry += buffer.positions.byte_len() as u64;
                    *geometry += std::mem::size_of_val(buffer.normals.as_slice()) as u64;
                    *geometry += std::mem::size_of_val(buffer.tangents.as_slice()) as u64;
                    *geometry += std::mem::size_of_val(buffer.skin.as_slice()) as u64;
                    *geometry += std::mem::size_of_val(buffer.secondary.as_slice()) as u64;
                    for attr in &buffer.attributes {
                        *geometry += std::mem::size_of_val(attr.values.as_slice()) as u64;
                    }
                }
                for primitive in &mesh.primitives {
                    *geometry += std::mem::size_of_val(primitive.indices.as_slice()) as u64;
                }
            }
        }
    }
    println!("models {models} LOD -> (models, triangles, vertex+index bytes) {levels:?}");
    Ok(())
}
