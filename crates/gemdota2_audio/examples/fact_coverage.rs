//! Produce one row per live simulator ID. Pass dotaoss_proto/registry/ids.txt.
//! Measured trigger roles and absent bindings remain distinct.
use gemdota2_audio::{Bindings, Catalog, Cooker, Routing};
use heatel::{DirSource, Vpk};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    path::PathBuf,
};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::args_os().nth(1).ok_or("expected ids.txt")?;
    let registry = fs::read_to_string(path)?;
    let root = PathBuf::from(env::var_os("DOTA_DIR").ok_or("set DOTA_DIR")?);
    let mounts = [root.clone(), root.join("../core")].map(|path| {
        let src = DirSource::new(path);
        let pak = Vpk::open(&src, "pak01_dir.vpk").expect("install archive");
        (src, pak)
    });
    let mut read = |path: &str| {
        let (source, archive) = mounts
            .iter()
            .find(|(_, pak)| pak.get(path).is_some())
            .ok_or_else(|| format!("missing {path}"))?;
        archive.read_file(source, path).map_err(|e| e.to_string())
    };
    let mut cook = Cooker::default();
    let mut table = Bindings::read(&mut read)?;
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")?;
    table.load(&mut cook, &mut read)?;
    let bank = Catalog::compile(&cook.graph, Routing::default(), table.roots())?;
    let map = table.bind(&bank).map_err(|e| format!("{e:?}"))?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    writeln!(out, "space\tid\tkey\tbehavior\troles\tunresolved")?;
    let mut totals = BTreeMap::<&str, [usize; 3]>::new();
    for line in registry
        .lines()
        .filter(|s| !s.starts_with('#') && !s.is_empty())
    {
        let [space, id, state, key]: [&str; 4] = line
            .splitn(4, ' ')
            .collect::<Vec<_>>()
            .try_into()
            .map_err(|_| "invalid ID registry")?;
        if state != "live" {
            continue;
        }
        let id = id.parse::<u16>()?;
        let joined = map.registry([(id, key)]).map_err(|e| format!("{e:?}"))?;
        let mut bindings = Vec::new();
        for edge in joined.get(&id).expect("registered id").keys() {
            for row in table.bindings(*edge, key) {
                bindings.push(format!(
                    "{}={}:{}:{:?}",
                    table.describe(*edge),
                    row.event,
                    if bank.silent(bank.event(&row.event).unwrap()) {
                        "silent"
                    } else {
                        "program"
                    },
                    row.origin
                ));
            }
        }
        let gap = table
            .missing
            .iter()
            .chain(&table.ambiguous)
            .filter(|m| m.subject == key)
            .map(|m| m.event.as_str())
            .collect::<Vec<_>>();
        let entry = totals.entry(space).or_default();
        entry[0] += 1;
        entry[1] += usize::from(!bindings.is_empty());
        entry[2] += usize::from(!gap.is_empty());
        writeln!(
            out,
            "{space}\t{id}\t{key}\t{}\t{}\t{}",
            table.behavior(key).unwrap_or(""),
            bindings.join(","),
            gap.join(",")
        )?;
    }
    out.flush()?;
    eprintln!("Live ids / with role / with missing or ambiguous references: {totals:?}");
    Ok(())
}
