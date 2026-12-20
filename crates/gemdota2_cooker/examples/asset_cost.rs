//! Linux loader and resident-lookup cost. No clocks in client code. Use
//! scheduled CPU nanoseconds so descheduling on a shared host is excluded.
#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use gemdota2_assets::{
        Appearance, AssetKey, AssetState, Assets, Epoch, HeroId, Model, Pack, Texture, Tier,
    };
    use gemdota2_cooker::{Catalog, Cosmetics, Install, Plan};
    use std::{env, fs, hint::black_box};
    fn cpu_ns() -> Result<u64, Box<dyn std::error::Error>> {
        Ok(fs::read_to_string("/proc/thread-self/schedstat")?
            .split_whitespace()
            .next()
            .ok_or("no task clock")?
            .parse()?)
    }

    let ids = env::args()
        .skip(1)
        .map(|s| {
            s.parse::<u16>()
                .ok()
                .and_then(HeroId::new)
                .ok_or("expected hero IDs")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if ids.is_empty() {
        return Err("supply hero IDs on the command line".into());
    }
    let start = cpu_ns()?;
    let cooked = {
        let install = Install::open(env::var_os("DOTA_DIR").ok_or("set DOTA_DIR")?)?;
        let catalog = Catalog::read(&install)?;
        let registry = Cosmetics::read(&install)?;
        let mut plan = Plan::new(Tier::Bc, 0);
        for id in ids {
            let template = catalog.hero(id).ok_or("hero not in this install")?;
            let manifest = registry.assemble(&install, template, &[], &mut plan)?;
            plan.appearance(manifest)?;
        }
        // In-memory probe only. Never fill the persistent cache with a synthetic install stamp.
        plan.cook(&install, [0; 32])?
    };
    let built = cpu_ns()?;
    let pack = Pack::open(&cooked.store.manifest, cooked.identity)?;
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for request in pack.requests(assets.epoch()) {
        assets.publish(pack.decode(request, &cooked.store.bundles[request.ordinal()].bytes)?)?;
    }
    let loaded = cpu_ns()?;
    let stored = cooked.store.manifest.len()
        + cooked
            .store
            .bundles
            .iter()
            .map(|b| b.bytes.len())
            .sum::<usize>();
    println!(
        "cook CPU {} ns, decode+publish CPU {} ns, {} bundles, {stored} stored bytes, {} raw bytes, {:?}",
        built - start,
        loaded - built,
        cooked.store.bundles.len(),
        pack.raw_bytes(),
        assets.census()
    );
    println!("missing {:?}", cooked.missing);
    drop(cooked);
    let textures = pack
        .keys::<Texture>()
        .filter_map(|key| match assets.get(key) {
            AssetState::Ready(image) => Some(image.gpu_bytes()),
            _ => None,
        })
        .sum::<usize>();
    let models = pack.keys::<Model>().collect::<Vec<_>>();
    let roots = pack.keys::<Appearance>().collect::<Vec<_>>();
    let status = fs::read_to_string("/proc/self/status")?;
    for line in status
        .lines()
        .filter(|line| line.starts_with("VmHWM:") || line.starts_with("VmRSS:"))
    {
        println!("{line}");
    }
    println!(
        "{} appearances, {} models, {textures} texture bytes",
        roots.len(),
        models.len()
    );
    fn frame(assets: &Assets, roots: &[AssetKey<Appearance>], models: &[AssetKey<Model>]) -> usize {
        let mut count = 0;
        for &key in roots {
            if let AssetState::Ready(a) = assets.get(key) {
                count += a.equipment.len();
            }
        }
        for &key in models {
            if let AssetState::Ready(model) = assets.get(key)
                && let Some(lod) = model.levels().next()
            {
                count += model.triangles(lod, model.default_mask);
            }
        }
        count
    }
    let expected = frame(&assets, &roots, &models);
    const FRAMES: u64 = 100_000;
    let mut samples = [0; 5];
    for sample in &mut samples {
        let start = cpu_ns()?;
        for _ in 0..FRAMES {
            let actual = frame(black_box(&assets), black_box(&roots), black_box(&models));
            assert_eq!(black_box(actual), expected);
        }
        *sample = (cpu_ns()? - start) / FRAMES;
    }
    samples.sort_unstable();
    println!("resident lookups and first LOD triangle counts CPU ns/frame {samples:?}");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This cost probe uses Linux thread accounting.");
}
