#![deny(clippy::float_arithmetic)]
#![forbid(unsafe_code)]
//! Offline Dota 2 Pack v13 unified CAS store CLI (`gemdota2_cooker`).
//!
//! Subcommands:
//!   - `cook --store DIR [--codec zstd|lz4] [--dota-dir DIR] [--replay FILE.drp | --map dota|demo --heroes all|...]`
//!   - `inspect <STORE_DIR> [--root <B3_HEX>]`
//!   - `verify <STORE_DIR> [--root <B3_HEX>]`
//!   - `abi`
//!   - `gc --store DIR [--keep <B3_HEX>...]`
//!   - `prune-cache [DIR] [--keep N] [--max-gib N] [--spare-minutes N] [--dry-run]`
#[cfg(not(target_arch = "wasm32"))]
mod cli {
    use gemdota2_assets::{Cache, Codec, Pack, Tier};
    use gemdota2_cooker::{
        CookOptions, Error, HeroSelection, MapChoice, Result, cook_abi_hex, cook_pack,
        inspect_replay, options_from_replay,
        pack_cache::{FULL_PACKS, Limits, PackCache, default_root},
        store_pack,
    };
    use std::{env, path::PathBuf, process::ExitCode, time::Duration};

    enum Command {
        Cook(CookArgs),
        Inspect {
            store: PathBuf,
            root: Option<[u8; 32]>,
        },
        Verify {
            store: PathBuf,
            root: Option<[u8; 32]>,
        },
        Abi {
            shape_only: bool,
        },
        Gc {
            store: PathBuf,
            keep: Vec<[u8; 32]>,
        },
        PruneCache {
            cache: PathBuf,
            limits: Limits,
            dry_run: bool,
        },
    }

    struct CookArgs {
        dota_dir: PathBuf,
        store: PathBuf,
        replay: Option<PathBuf>,
        map: MapChoice,
        heroes: HeroSelection,
        tier: Tier,
        codec: Codec,
        skip_mips: u8,
        all_units: Option<bool>,
    }

    fn usage() -> &'static str {
        "usage:\n  \
         gemdota2_cooker cook --store DIR [--codec zstd|lz4] [--dota-dir DIR] \
         (--replay FILE.drp | --map dota|demo --heroes all|name1,name2) \
         [--tier bc|astc|etc2] [--skip-mips N] [--all-units]\n  \
         gemdota2_cooker inspect <STORE_DIR> [--root <B3_HEX>]\n  \
         gemdota2_cooker verify <STORE_DIR> [--root <B3_HEX>]\n  \
         gemdota2_cooker abi [--shape]\n  \
         gemdota2_cooker gc --store DIR [--keep <B3_HEX>...]\n  \
         gemdota2_cooker prune-cache [DIR] [--keep N] [--max-gib N] [--spare-minutes N] [--dry-run]\n    \
         DIR holds one pack per directory; by default that of the full packs in $GEMDOTA_PACK_CACHE"
    }

    fn parse_hex32(raw: &str) -> std::result::Result<[u8; 32], String> {
        let hash = blake3::Hash::from_hex(raw.trim())
            .map_err(|_| format!("invalid 64-char BLAKE3 hex root {raw:?}"))?;
        Ok(*hash.as_bytes())
    }

    fn parse_args() -> std::result::Result<Command, String> {
        let mut args: Vec<String> = env::args().skip(1).collect();
        if args.is_empty() {
            return Err(usage().to_owned());
        }
        // Allow optional explicit `cook` subcommand; default to `cook` if flags come first.
        let sub = if args[0].starts_with('-') {
            "cook".to_owned()
        } else {
            args.remove(0)
        };
        match sub.as_str() {
            "abi" => match args.as_slice() {
                [] => Ok(Command::Abi { shape_only: false }),
                [flag] if flag == "--shape" => Ok(Command::Abi { shape_only: true }),
                _ => Err(format!("unexpected arguments to abi\n{}", usage())),
            },
            "cook" => parse_cook(args),
            "inspect" => {
                parse_store_root(args).map(|(store, root)| Command::Inspect { store, root })
            }
            "verify" => parse_store_root(args).map(|(store, root)| Command::Verify { store, root }),
            "gc" => parse_gc(args),
            "prune-cache" => parse_prune_cache(args),
            "--help" | "-h" | "help" => Err(usage().to_owned()),
            other => Err(format!("unknown subcommand {other:?}\n{}", usage())),
        }
    }

    fn parse_cook(args: Vec<String>) -> std::result::Result<Command, String> {
        let mut it = args.into_iter();
        let mut dota_dir = env::var_os("DOTA_DIR").map(PathBuf::from);
        let mut store = None;
        let mut replay = None;
        let mut map = MapChoice::Dota;
        let mut heroes = HeroSelection::All;
        let mut tier = Tier::Bc;
        let mut codec = Codec::Zstd;
        let mut skip_mips = 0_u8;
        let mut all_units = None;

        while let Some(arg) = it.next() {
            let mut next = |flag: &str| -> std::result::Result<String, String> {
                it.next()
                    .ok_or_else(|| format!("missing value for {flag}\n{}", usage()))
            };
            match arg.as_str() {
                "--dota-dir" => dota_dir = Some(PathBuf::from(next("--dota-dir")?)),
                "--store" => store = Some(PathBuf::from(next("--store")?)),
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
                "--codec" => {
                    codec = match next("--codec")?.as_str() {
                        "zstd" => Codec::Zstd,
                        "lz4" => Codec::Lz4,
                        "raw" => Codec::Raw,
                        other => {
                            return Err(format!("unknown codec {other:?} (expected zstd|lz4|raw)"));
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
        let store = store.ok_or_else(|| format!("missing --store DIR\n{}", usage()))?;
        Ok(Command::Cook(CookArgs {
            dota_dir,
            store,
            replay,
            map,
            heroes,
            tier,
            codec,
            skip_mips,
            all_units,
        }))
    }

    fn parse_store_root(
        args: Vec<String>,
    ) -> std::result::Result<(PathBuf, Option<[u8; 32]>), String> {
        let mut it = args.into_iter();
        let mut store = None;
        let mut root = None;
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--store" => {
                    store = Some(PathBuf::from(
                        it.next()
                            .ok_or_else(|| "missing value for --store".to_owned())?,
                    ));
                }
                "--root" => {
                    let raw = it
                        .next()
                        .ok_or_else(|| "missing value for --root".to_owned())?;
                    root = Some(parse_hex32(&raw)?);
                }
                "--help" | "-h" => return Err(usage().to_owned()),
                other if !other.starts_with('-') && store.is_none() => {
                    store = Some(PathBuf::from(other));
                }
                other => return Err(format!("unexpected argument {other:?}\n{}", usage())),
            }
        }
        let store = store.ok_or_else(|| format!("missing <STORE_DIR>\n{}", usage()))?;
        Ok((store, root))
    }

    fn parse_gc(args: Vec<String>) -> std::result::Result<Command, String> {
        let mut it = args.into_iter();
        let mut store = None;
        let mut keep = Vec::new();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--store" => {
                    store = Some(PathBuf::from(
                        it.next()
                            .ok_or_else(|| "missing value for --store".to_owned())?,
                    ));
                }
                "--keep" => {
                    let raw = it
                        .next()
                        .ok_or_else(|| "missing value for --keep".to_owned())?;
                    keep.push(parse_hex32(&raw)?);
                }
                "--help" | "-h" => return Err(usage().to_owned()),
                other if !other.starts_with('-') && store.is_none() => {
                    store = Some(PathBuf::from(other));
                }
                other => return Err(format!("unexpected argument {other:?}\n{}", usage())),
            }
        }
        let store = store.ok_or_else(|| format!("missing --store DIR\n{}", usage()))?;
        Ok(Command::Gc { store, keep })
    }

    fn parse_prune_cache(args: Vec<String>) -> std::result::Result<Command, String> {
        let mut it = args.into_iter();
        let mut cache = None;
        let mut limits = Limits::full();
        let mut dry_run = false;
        while let Some(arg) = it.next() {
            let mut number = || -> std::result::Result<u64, String> {
                let value = it.next().and_then(|value| value.parse::<u32>().ok());
                value
                    .map(u64::from)
                    .ok_or_else(|| format!("{arg} takes a number\n{}", usage()))
            };
            match arg.as_str() {
                "--keep" => limits.packs = number()? as usize,
                "--max-gib" => limits.bytes = number()? << 30,
                "--spare-minutes" => limits.spared = Duration::from_secs(number()? * 60),
                "--dry-run" => dry_run = true,
                "--help" | "-h" => return Err(usage().to_owned()),
                other if !other.starts_with('-') && cache.is_none() => {
                    cache = Some(PathBuf::from(other));
                }
                other => return Err(format!("unexpected argument {other:?}\n{}", usage())),
            }
        }
        Ok(Command::PruneCache {
            cache: cache.unwrap_or_else(|| default_root().join(FULL_PACKS)),
            limits,
            dry_run,
        })
    }

    fn open_target_pack(cache: &Cache, root: Option<[u8; 32]>) -> Result<Pack> {
        match root {
            Some(r) => Ok(cache.open_root(r)?),
            None => Ok(cache.open_current()?),
        }
    }

    fn run(cmd: Command) -> Result<()> {
        match cmd {
            Command::Abi { shape_only } => {
                if shape_only {
                    println!("{}", blake3::Hash::from(gemdota2_assets::SCHEMA_SHAPE));
                } else {
                    println!("{}", cook_abi_hex());
                }
                Ok(())
            }
            Command::Cook(cli) => run_cook(cli),
            Command::Inspect { store, root } => {
                let cache = Cache::new(&store);
                let pack = open_target_pack(&cache, root)?;
                println!(
                    "root={} format={} schema={} tier={:?} buckets={} entries={} stored={} B raw={} B",
                    blake3::Hash::from(pack.graph()),
                    pack.abi().format,
                    pack.abi().schema,
                    pack.identity().tier,
                    pack.bucket_count(),
                    pack.entry_count(),
                    pack.stored_bytes(),
                    pack.raw_bytes(),
                );
                for (ord, b) in pack.buckets().iter().enumerate() {
                    println!(
                        "  [{ord:3}] {:32} role={:?} codec={} stored={:9} raw={:9} slots={} extra={} deps={}",
                        b.name,
                        b.role,
                        b.codec.as_str(),
                        b.stored_len,
                        b.raw_len,
                        b.slots().len(),
                        b.extra_slots.len(),
                        b.deps.len(),
                    );
                }
                Ok(())
            }
            Command::Verify { store, root } => {
                let cache = Cache::new(&store);
                let pack = open_target_pack(&cache, root)?;
                cache.verify_root(pack.graph())?;
                println!(
                    "verified OK: root={} buckets={} stored={} B raw={} B",
                    blake3::Hash::from(pack.graph()),
                    pack.bucket_count(),
                    pack.stored_bytes(),
                    pack.raw_bytes(),
                );
                Ok(())
            }
            Command::Gc { store, keep } => {
                let cache = Cache::new(&store);
                let removed = cache.gc(&keep)?;
                println!(
                    "gc removed {} roots and {} blobs",
                    removed.removed_roots, removed.removed_blobs
                );
                Ok(())
            }
            Command::PruneCache {
                cache,
                limits,
                dry_run,
            } => {
                let packs = PackCache::new(&cache, limits);
                let (did, gone) = if dry_run {
                    ("would remove", packs.rehearse()?)
                } else {
                    ("removed", packs.evict()?)
                };
                for pack in &gone {
                    println!("{did} {} ({} MiB)", pack.key, pack.bytes >> 20);
                }
                let bytes: u64 = gone.iter().map(|pack| pack.bytes).sum();
                println!(
                    "{did} {} packs from {}, {} MiB",
                    gone.len(),
                    cache.display(),
                    bytes >> 20
                );
                Ok(())
            }
        }
    }

    fn run_cook(cli: CookArgs) -> Result<()> {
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
        options.codec = cli.codec;
        options.skip_mips = cli.skip_mips;
        if let Some(flag) = cli.all_units {
            options.include_all_units = flag;
        }

        let report = cook_pack(&options)?;
        let cache = Cache::new(&cli.store);
        store_pack(&cache, &report.cooked.store)?;
        println!(
            "CAS store written: {} (root={})",
            cli.store.display(),
            blake3::Hash::from(report.cooked.store.root_b3)
        );
        println!(
            "cooked identity={} codec={} buckets={} stored={} B raw={} B entries={} missing={}",
            report.cooked.identity,
            options.codec.as_str(),
            report.bucket_count,
            report.stored_bytes,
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
        println!(
            "partition audit: unreachable={} cross_hero={} cross_map={} hero_map={} menu_bleed={} unclosed_plans={} uncovered_roots={} extra_kib={} hero_p50={} KiB hero_max={} KiB",
            report.audit.unreachable_buckets,
            report.audit.cross_hero_dep_edges,
            report.audit.cross_map_bleed_buckets,
            report.audit.hero_map_bleed_buckets,
            report.audit.menu_match_bleed_edges,
            report.audit.unclosed_plan_buckets,
            report.audit.uncovered_lookup_roots,
            report.audit.extra_duplicated_bytes / 1024,
            report.audit.hero_p50_stored / 1024,
            report.audit.hero_max_stored / 1024,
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
