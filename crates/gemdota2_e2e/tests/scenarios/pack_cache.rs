//! Shared content-addressed reusable pack cache for `gemdota2_e2e`.
//!
//! Eliminates repeated 500+ MB pack cooks across test binaries and processes by
//! storing dual native + HTTP-206 web packs under `GEMDOTA_PACK_CACHE` (or
//! `$CARGO_TARGET_DIR/gemdota2-pack-cache`), keyed by
//! `BLAKE3(COOK_FINGERPRINT || PACK_VERSION || DESCRIPTOR_VERSION || canonical CookOptions || DOTA_DIR steam.inf & pak01_dir.vpk)`
//! and published atomically via a same-filesystem temp dir + `.ready` marker + rename.
use gemdota2_assets::{
    Cache, Descriptor, Pack,
    cook::{CookOptions, cook_cache_key_hex, cook_pack},
};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

fn key_lock(key: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<BTreeMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let table = LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

/// Resolve the content-addressed pack cache directory:
/// `GEMDOTA_PACK_CACHE`, or `$CARGO_TARGET_DIR/gemdota2-pack-cache`, or `<workspace>/target/gemdota2-pack-cache`.
pub(super) fn cache_root() -> PathBuf {
    if let Some(dir) = env::var_os("GEMDOTA_PACK_CACHE").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(target) = env::var_os("CARGO_TARGET_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(target).join("gemdota2-pack-cache");
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .join("target/gemdota2-pack-cache")
}

/// Verify that `dir` contains a complete, `.ready`-marked, BLAKE3-valid dual pack
/// (native `Cache` + `pack.desc` + `pack.manifest` + `pack.bin`).
pub(super) fn is_ready_dual_pack(dir: &Path) -> bool {
    dir.join(".ready").is_file()
        && dir.join("pack.desc").is_file()
        && dir.join("pack.manifest").is_file()
        && dir.join("pack.bin").is_file()
        && Cache::new(dir).open_descriptor().is_ok()
}

/// Reuse an existing valid dual pack matching `options` or cook & publish it atomically.
pub(super) fn ensure_dual_pack(options: &CookOptions) -> PathBuf {
    let root = cache_root();
    ensure_dual_pack_in(&root, options)
}

/// Open a cached (or freshly atomically cooked) dual pack ready for native `Cache::load`
/// and web HTTP-206 (`pack.desc` / `pack.manifest` / `pack.bin`) reads.
pub(super) fn open_cached_pack(options: &CookOptions) -> (PathBuf, Cache, Descriptor, Arc<Pack>) {
    let dir = ensure_dual_pack(options);
    let cache = Cache::new(&dir);
    let (desc, pack) = cache
        .open_descriptor()
        .expect("open verified cached pack descriptor");
    (dir, cache, desc, Arc::new(pack))
}

fn ensure_dual_pack_in(root: &Path, options: &CookOptions) -> PathBuf {
    let key_hex = cook_cache_key_hex(options).expect("compute content-addressed pack cache key");
    let entry_dir = root.join(&key_hex);
    if is_ready_dual_pack(&entry_dir) {
        return entry_dir;
    }

    let lock = key_lock(&key_hex);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if is_ready_dual_pack(&entry_dir) {
        return entry_dir;
    }

    fs::create_dir_all(root).expect("create pack cache root");
    let stage_dir = root.join(format!(
        ".tmp-{key_hex}-{}-{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    super::remove_dir_if_exists(&stage_dir);
    fs::create_dir_all(&stage_dir).expect("create pack cache staging dir");

    let report = cook_pack(options).expect("cook scoped dual pack");
    let stage_cache = Cache::new(&stage_dir);
    stage_cache
        .store(report.cooked.identity, &report.cooked.bytes)
        .expect("store native cache shards");
    stage_cache
        .store_descriptor(&report.descriptor)
        .expect("store pack.desc");

    let bin_file = File::create(stage_dir.join("pack.bin")).expect("create pack.bin");
    let manifest = report
        .cooked
        .bytes
        .write_web(report.cooked.identity, bin_file)
        .expect("write pack.bin");
    let mut mf = File::create(stage_dir.join("pack.manifest")).expect("create pack.manifest");
    mf.write_all(&manifest.encode())
        .expect("write pack.manifest");
    mf.sync_all().expect("sync pack.manifest");

    let mut ready = File::create(stage_dir.join(".ready")).expect("create .ready marker");
    ready
        .write_all(format!("{key_hex}\n").as_bytes())
        .expect("write .ready marker");
    ready.sync_all().expect("sync .ready marker");

    if !is_ready_dual_pack(&stage_dir) {
        super::remove_dir_if_exists(&stage_dir);
        panic!("staged dual pack failed self-verification before publish");
    }

    match fs::rename(&stage_dir, &entry_dir) {
        Ok(()) => entry_dir,
        Err(err) => {
            super::remove_dir_if_exists(&stage_dir);
            if is_ready_dual_pack(&entry_dir) {
                entry_dir
            } else {
                panic!(
                    "atomic pack cache publish failed ({} -> {}): {err}",
                    stage_dir.display(),
                    entry_dir.display()
                );
            }
        }
    }
}

#[test]
fn pack_cache_key_invalidates_on_options_and_version_and_requires_ready_marker() {
    use gemdota2_assets::{
        COOK_FINGERPRINT, DESCRIPTOR_VERSION, PACK_VERSION, Tier,
        cook::{HeroSelection, MapChoice, cook_cache_key_with},
    };
    use gemdota2_testkit::{Expected, expect};

    let tmp = env::temp_dir().join(format!(
        "gemdota2_pack_cache_unit_{}_{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    super::remove_dir_if_exists(&tmp);
    let dota = tmp.join("dota");
    fs::create_dir_all(&dota).expect("create synthetic dota dir");
    fs::write(dota.join("steam.inf"), b"ClientVersion=7029\n").expect("write steam.inf");
    fs::write(dota.join("pak01_dir.vpk"), b"vpk-bytes").expect("write pak01_dir.vpk");

    let opts = CookOptions::for_map(
        dota.clone(),
        MapChoice::Dota,
        HeroSelection::List(vec!["hero_a".into(), "hero_b".into()]),
    );
    let k0 = cook_cache_key_with(&opts, PACK_VERSION, DESCRIPTOR_VERSION, COOK_FINGERPRINT)
        .expect("base key");
    let mut opts_mips = opts.clone();
    opts_mips.skip_mips = 1;
    let k_mips = cook_cache_key_with(
        &opts_mips,
        PACK_VERSION,
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
    )
    .expect("skip_mips key");
    let mut opts_tier = opts.clone();
    opts_tier.tier = Tier::Etc2;
    let k_tier = cook_cache_key_with(
        &opts_tier,
        PACK_VERSION,
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
    )
    .expect("tier key");
    let k_pack_ver = cook_cache_key_with(
        &opts,
        PACK_VERSION.wrapping_add(1),
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
    )
    .expect("pack version key");
    let k_desc_ver = cook_cache_key_with(
        &opts,
        PACK_VERSION,
        DESCRIPTOR_VERSION.wrapping_add(1),
        COOK_FINGERPRINT,
    )
    .expect("descriptor version key");
    let mut alt_fp = COOK_FINGERPRINT;
    alt_fp[0] ^= 0xff;
    let k_fp = cook_cache_key_with(&opts, PACK_VERSION, DESCRIPTOR_VERSION, alt_fp)
        .expect("cooker fingerprint key");

    // Incomplete directory without .ready marker must never be treated as a cache hit.
    let incomplete = tmp.join("incomplete");
    fs::create_dir_all(&incomplete).expect("create incomplete dir");
    fs::write(incomplete.join("pack.desc"), b"stub").expect("stub desc");
    fs::write(incomplete.join("pack.manifest"), b"stub").expect("stub manifest");
    fs::write(incomplete.join("pack.bin"), b"stub").expect("stub bin");

    expect(
        (
            k0 != k_mips,
            k0 != k_tier,
            k0 != k_pack_ver,
            k0 != k_desc_ver,
            k0 != k_fp,
            !is_ready_dual_pack(&incomplete),
        ),
        Expected::contract(
            "pack cache key invalidates on options/pack_version/descriptor_version/cook_fingerprint and rejects dirs without .ready",
            (true, true, true, true, true, true),
        ),
    );
    super::remove_dir_if_exists(&tmp);
}
