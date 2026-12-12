//! Offline coverage gate. Keep reference paths and counts, never resource bytes.
#[cfg(not(target_arch = "wasm32"))]
#[path = "stock/scan.rs"]
mod scan;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use gemdota2_assets::cook::{Coverage, Install};
    use std::{env, fs, path::Path};
    let mut args = env::args().skip(1);
    let action = args.next().unwrap_or_else(|| "--check".to_owned());
    if !matches!(action.as_str(), "--check" | "--record" | "--report") {
        return Err("stock --check|--record|--report [domain ...]".into());
    }
    let mut requested = Vec::new();
    let mut additions = Vec::new();
    for arg in args {
        if let Some(name) = arg.strip_prefix("--add=") {
            additions.push(name.to_owned());
        } else {
            requested.push(arg);
        }
    }
    let additions = additions
        .iter()
        .map(|name| name.split_once('=').ok_or("--add=CLASS=PATH"))
        .collect::<Result<Vec<_>, _>>()?;
    if !additions.is_empty() && (requested.len() != 1 || action != "--record") {
        return Err("additions require --record with exactly one domain".into());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("coverage");
    let directory = std::path::PathBuf::from(env::var_os("DOTA_DIR").ok_or("set DOTA_DIR")?);
    let install = Install::open(&directory)?
        .with_core(directory.join("../core"))?
        .overlay("maps/dota.vpk")?;
    let mut checked = 0;
    for name in [
        "roster",
        "map",
        "effects",
        "images",
        "sound",
        "variants",
        "documents",
    ] {
        if !requested.is_empty() && !requested.iter().any(|s| s == name) {
            continue;
        }
        let snapshot = scan::collect(&install, name)?;
        let report = snapshot.report();
        let path = root.join(format!("{name}.tsv"));
        let mut failures = 0;
        for line in report.lines().skip(1) {
            if line.starts_with("class\t") {
                println!("{}", line.rsplit_once('\t').unwrap().0);
            } else {
                failures += 1;
                if failures <= 5 || action == "--report" {
                    eprintln!("{line}");
                }
            }
        }
        println!("{name} {failures} failed checks");
        if action != "--report" {
            if path.try_exists()? || action == "--check" {
                let baseline = fs::read_to_string(&path)?;
                if additions.is_empty() {
                    Coverage::check(&baseline, &report)?;
                } else {
                    snapshot.check_growth(&baseline, &additions)?;
                }
                if action == "--check" && report != baseline {
                    return Err(format!("refresh improved coverage with --record {name}").into());
                }
            }
            if action == "--record" {
                fs::write(path, report)?;
            }
        }
        checked += 1;
    }
    if !requested.is_empty() && checked != requested.len() {
        return Err("unknown or duplicate domain".into());
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn main() {}
