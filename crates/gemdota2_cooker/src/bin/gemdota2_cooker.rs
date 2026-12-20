#![deny(clippy::float_arithmetic)]
#![forbid(unsafe_code)]
//! Offline Dota 2 asset pack cooker (`gemdota2_cooker`).
//! Produces a verified native `Cache` directory (`pack.desc` + `.index` + `.shard`s)
//! and/or an HTTP 206 range-streamable web bundle (`pack.bin` + `pack.manifest` + `pack.desc`).
#[cfg(not(target_arch = "wasm32"))]
mod cli {
    use gemdota2_assets::{Cache, Tier};
    use gemdota2_cooker::{
        CookOptions, Error, HeroSelection, MapChoice, Result, cook_pack, inspect_replay,
        options_from_replay,
    };
    use std::{
        env,
        fs::{self, File},
        io::Write,
        path::PathBuf,
        process::ExitCode,
    };

    struct Cli {
        dota_dir: PathBuf,
        out: Option<PathBuf>,
        web_out: Option<PathBuf>,
        replay: Option<PathBuf>,
        map: MapChoice,
        heroes: HeroSelection,
        tier: Tier,
        skip_mips: u8,
        all_units: Option<bool>,
    }

    fn usage() -> &'static str {
        "usage: gemdota2_cooker --dota-dir DIR (--out CACHE_DIR | --web-out WEB_DIR)... \
     (--replay FILE.drp | --map dota|demo --heroes all|name1,name2) \
     [--tier bc|astc|etc2] [--skip-mips N] [--all-units]"
    }

    fn parse_args() -> std::result::Result<Cli, String> {
        let mut args = env::args().skip(1);
        let mut dota_dir = env::var_os("DOTA_DIR").map(PathBuf::from);
        let mut out = None;
        let mut web_out = None;
        let mut replay = None;
        let mut map = MapChoice::Dota;
        let mut heroes = HeroSelection::All;
        let mut tier = Tier::Bc;
        let mut skip_mips = 0_u8;
        let mut all_units = None;

        while let Some(arg) = args.next() {
            let mut next = |flag: &str| -> std::result::Result<String, String> {
                args.next()
                    .ok_or_else(|| format!("missing value for {flag}\n{}", usage()))
            };
            match arg.as_str() {
                "--dota-dir" => dota_dir = Some(PathBuf::from(next("--dota-dir")?)),
                "--out" => out = Some(PathBuf::from(next("--out")?)),
                "--web-out" => web_out = Some(PathBuf::from(next("--web-out")?)),
                "--replay" => replay = Some(PathBuf::from(next("--replay")?)),
                "--map" => {
                    map = match next("--map")?.as_str() {
                        "dota" => MapChoice::Dota,
                        "demo" => MapChoice::Demo,
                        other => return Err(format!("unknown map {other:?} (expected dota|demo)")),
                    };
                }
                "--heroes" => {
                    let raw = next("--heroes")?;
                    heroes = if raw.eq_ignore_ascii_case("all") {
                        HeroSelection::All
                    } else {
                        HeroSelection::List(raw.split(',').map(str::to_owned).collect())
                    };
                }
                "--tier" => {
                    tier = match next("--tier")?.as_str() {
                        "bc" => Tier::Bc,
                        "astc" => Tier::Astc,
                        "etc2" => Tier::Etc2,
                        other => {
                            return Err(format!("unknown tier {other:?} (expected bc|astc|etc2)"));
                        }
                    };
                }
                "--skip-mips" => {
                    skip_mips = next("--skip-mips")?
                        .parse()
                        .map_err(|_| "invalid --skip-mips integer".to_owned())?;
                }
                "--all-units" => all_units = Some(true),
                "--help" | "-h" => return Err(usage().to_owned()),
                other => return Err(format!("unexpected argument {other:?}\n{}", usage())),
            }
        }

        let dota_dir = dota_dir.ok_or_else(|| format!("missing --dota-dir\n{}", usage()))?;
        if out.is_none() && web_out.is_none() {
            return Err(format!("specify --out and/or --web-out\n{}", usage()));
        }
        Ok(Cli {
            dota_dir,
            out,
            web_out,
            replay,
            map,
            heroes,
            tier,
            skip_mips,
            all_units,
        })
    }

    fn run(cli: Cli) -> Result<()> {
        let mut options = if let Some(replay_path) = &cli.replay {
            let summary = inspect_replay(replay_path)?;
            println!(
                "replay: map={:?} ticks={} heroes={:?} templates={} abilities={}",
                summary.map,
                summary.ticks,
                summary.heroes,
                summary.templates.len(),
                summary.abilities.len()
            );
            options_from_replay(cli.dota_dir, &summary)
        } else {
            CookOptions::for_map(cli.dota_dir, cli.map, cli.heroes)
        };
        options.tier = cli.tier;
        options.skip_mips = cli.skip_mips;
        if let Some(flag) = cli.all_units {
            options.include_all_units = flag;
        }

        let report = cook_pack(&options)?;

        if let Some(cache_dir) = &cli.out {
            let cache = Cache::new(cache_dir);
            let _pack = cache.store(report.cooked.identity, &report.cooked.bytes)?;
            cache.store_descriptor(&report.descriptor)?;
            println!("native cache written: {}", cache_dir.display());
        }

        if let Some(web_dir) = &cli.web_out {
            fs::create_dir_all(web_dir)?;
            let bin_path = web_dir.join("pack.bin");
            let file = File::create(&bin_path)?;
            let manifest = report
                .cooked
                .bytes
                .write_web(report.cooked.identity, file)?;
            let mut manifest_file = File::create(web_dir.join("pack.manifest"))?;
            manifest_file.write_all(&manifest.encode())?;
            let mut desc_file = File::create(web_dir.join("pack.desc"))?;
            desc_file.write_all(&report.descriptor.encode())?;
            println!(
                "web bundle written: {} ({} bytes pack.bin, {} bytes index)",
                web_dir.display(),
                manifest.byte_len(),
                manifest.index().byte_len()
            );
        }

        let stored_bytes: usize = report.cooked.bytes.index.len()
            + report
                .cooked
                .bytes
                .shards
                .iter()
                .map(Vec::len)
                .sum::<usize>();
        println!(
            "cooked identity={} graph={} shards={} stored={} B raw={} B entries={} missing={}",
            report.cooked.identity,
            blake3::Hash::from(report.pack_graph),
            report.shard_count,
            stored_bytes,
            report.raw_bytes,
            report.total_entries,
            report.cooked.missing.len()
        );
        println!(
            "coverage: heroes={} units={} hud_layouts={} fonts={} locales={} particles={} sounds={}",
            report.hero_count,
            report.unit_count,
            report.hud_layout_count,
            report.font_count,
            report.locale_count,
            report.particle_count,
            report.sound_count
        );
        println!("entries by kind: {:?}", report.kind_counts);
        if !report.cooked.missing.is_empty() {
            let sample: Vec<&str> = report
                .cooked
                .missing
                .iter()
                .take(8)
                .map(String::as_str)
                .collect();
            println!(
                "missing ({}): {:?}{}",
                report.cooked.missing.len(),
                sample,
                if report.cooked.missing.len() > 8 {
                    " ..."
                } else {
                    ""
                }
            );
            return Err(Error::MissingPanorama {
                path: report.cooked.missing[0].clone(),
                origin: format!(
                    "{} missing entries during cook",
                    report.cooked.missing.len()
                ),
            });
        }
        Ok(())
    }

    pub fn main() -> ExitCode {
        let cli = match parse_args() {
            Ok(cli) => cli,
            Err(msg) => {
                eprintln!("{msg}");
                return ExitCode::from(2);
            }
        };
        match run(cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let _: Error = err;
                eprintln!("cook failed: {err}");
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    cli::main()
}

#[cfg(target_arch = "wasm32")]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
