//! Shared content-addressed reusable pack cache for `gemdota2_e2e`.
//!
//! Eliminates repeated 500+ MB pack cooks across test binaries and processes by
//! storing dual native + HTTP-206 web packs under `GEMDOTA_PACK_CACHE` (or
//! `$CARGO_TARGET_DIR/gemdota2-pack-cache`), keyed by
//! `BLAKE3(COOK_FINGERPRINT || dotaoss_core::BUILD_ID || PACK_VERSION || DESCRIPTOR_VERSION || canonical CookOptions || DOTA_DIR steam.inf & pak01_dir.vpk)`
//! and published atomically under a per-key cross-process `flock` via a same-filesystem
//! temp dir + `.ready` marker + rename, with stale `.tmp-*` sweep, corrupt-entry recovery,
//! and bounded eviction.
use gemdota2_assets::{Cache, Completion, Descriptor, Pack, Request};
use gemdota2_client::Client;
use gemdota2_cooker::{CookOptions, cook_cache_key_hex, cook_pack};
use gemdota2_engine::api::Instant;
use gemdota2_present::{PresentError, Presenter};

/// Test-only helper pulling shards currently requested by `Client::desired_shard_requests`
/// across dependency waves (T14: shared across `loader_barrier`, `local_demo`, `rts_playability`,
/// and `feed_needed_shards`).
pub(super) fn pump_client_needed(
    client: &mut Client,
    cache: &Cache,
    pack: &Pack,
    at: Instant,
) -> usize {
    let mut loaded = 0usize;
    for _ in 0..8 {
        let reqs = client.desired_shard_requests();
        if reqs.is_empty() {
            break;
        }
        for req in reqs {
            if let Ok(completion) = cache.load(pack, req) {
                client
                    .on_pack_ready(at, completion)
                    .expect("publish needed shard");
                loaded += 1;
            } else {
                client
                    .on_pack_failed(at, req, false)
                    .expect("mark shard failed");
            }
        }
        client.hydrate_pack(at);
    }
    loaded
}

/// Test-only helper pulling shards currently requested by `Presenter::desired_shard_requests`
/// across dependency waves (production hosts load shards off-thread via `NativePackLoader` /
/// `client.js`, never synchronously on the render path — Gate G44).
pub(super) fn feed_needed_shards(
    presenter: &mut Presenter,
    at: Instant,
    pack: &Pack,
    mut load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
) -> Result<usize, PresentError> {
    let mut loaded = 0usize;
    for _ in 0..8 {
        let reqs = presenter.desired_shard_requests();
        if reqs.is_empty() {
            break;
        }
        for req in reqs {
            match load_shard(pack, req) {
                Ok(completion) => {
                    presenter.on_pack_ready(at, completion)?;
                    loaded += 1;
                }
                Err(_) => {
                    presenter.on_pack_failed(at, req, false)?;
                }
            }
        }
        presenter.hydrate_pack(at);
    }
    Ok(loaded)
}
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::UNIX_EPOCH,
};

const MAX_CACHE_ENTRIES: usize = 8;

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

fn lock_file_path(root: &Path, key: &str) -> PathBuf {
    root.join(format!("{key}.lock"))
}

fn open_lock_file(root: &Path, key: &str) -> std::io::Result<File> {
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_file_path(root, key))
}

fn lock_key_exclusive(root: &Path, key: &str) -> File {
    let file = open_lock_file(root, key).expect("open per-key pack cache lock file");
    file.lock().expect("acquire per-key pack cache flock");
    file
}

fn try_lock_key_file(root: &Path, key: &str) -> Option<File> {
    let file = open_lock_file(root, key).ok()?;
    file.try_lock().ok()?;
    Some(file)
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

/// Sweep orphaned `.tmp-*` staging directories and `.corrupt-*` trash directories whose
/// per-key lock is either held by this caller (`held_key`) or uncontended across processes.
fn sweep_stale_staging_dirs(root: &Path, held_key: Option<&str>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(rest) = name
            .strip_prefix(".tmp-")
            .or_else(|| name.strip_prefix(".corrupt-"))
            .or_else(|| name.strip_prefix(".evict-"))
        else {
            continue;
        };
        let entry_key = rest.split('-').next().unwrap_or("");
        if entry_key.is_empty() || held_key == Some(entry_key) {
            super::remove_dir_if_exists(&path);
            continue;
        }
        let mutex = key_lock(entry_key);
        let Ok(_in_proc) = mutex.try_lock() else {
            continue;
        };
        let Some(_flock) = try_lock_key_file(root, entry_key) else {
            continue;
        };
        super::remove_dir_if_exists(&path);
    }
}

/// Evict the oldest ready pack-cache entries beyond `max_entries` ordered by `.ready` mtime,
/// skipping `protect_key` and any entry whose lock is currently held.
fn evict_oldest_entries(root: &Path, max_entries: usize, protect_key: &str) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut ready_dirs: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') || name.ends_with(".lock") {
            continue;
        }
        let ready = path.join(".ready");
        if !ready.is_file() {
            continue;
        }
        let mtime = fs::metadata(&ready)
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        ready_dirs.push((mtime, name, path));
    }
    if ready_dirs.len() <= max_entries {
        return;
    }
    ready_dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut remaining = ready_dirs.len();
    for (_, key, path) in ready_dirs {
        if remaining <= max_entries {
            break;
        }
        if key == protect_key {
            continue;
        }
        let mutex = key_lock(&key);
        let Ok(_in_proc) = mutex.try_lock() else {
            continue;
        };
        let Some(_flock) = try_lock_key_file(root, &key) else {
            continue;
        };
        // Rename out of the live namespace while holding the lock before recursive removal,
        // and never unlink `{key}.lock` so concurrent flock waiters keep mutual exclusion.
        let trash = root.join(format!(
            ".evict-{key}-{}-{}",
            std::process::id(),
            STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        if fs::rename(&path, &trash).is_ok() {
            super::remove_dir_if_exists(&trash);
        } else {
            super::remove_dir_if_exists(&path);
        }
        remaining -= 1;
    }
}

fn touch_ready_marker(entry_dir: &Path, key_hex: &str) {
    let ready = entry_dir.join(".ready");
    if let Ok(mut file) = OpenOptions::new().write(true).truncate(true).open(&ready)
        && let Err(err) = file.write_all(format!("{key_hex}\n").as_bytes())
    {
        eprintln!("touch pack cache .ready {}: {err}", ready.display());
    }
}

fn move_aside_corrupt_entry(root: &Path, key_hex: &str, entry_dir: &Path) {
    if !entry_dir.exists() {
        return;
    }
    let trash = root.join(format!(
        ".corrupt-{key_hex}-{}-{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if fs::rename(entry_dir, &trash).is_ok() {
        super::remove_dir_if_exists(&trash);
    } else {
        super::remove_dir_if_exists(entry_dir);
    }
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
    ensure_entry_in(
        root,
        &key_hex,
        MAX_CACHE_ENTRIES,
        is_ready_dual_pack,
        |stage_dir| {
            let report = cook_pack(options).expect("cook scoped dual pack");
            let stage_cache = Cache::new(stage_dir);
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
            let mut mf =
                File::create(stage_dir.join("pack.manifest")).expect("create pack.manifest");
            mf.write_all(&manifest.encode())
                .expect("write pack.manifest");
            mf.sync_all().expect("sync pack.manifest");
        },
    )
}

fn ensure_entry_in(
    root: &Path,
    key_hex: &str,
    max_entries: usize,
    is_valid: impl Fn(&Path) -> bool,
    populate: impl FnOnce(&Path),
) -> PathBuf {
    let entry_dir = root.join(key_hex);
    if is_valid(&entry_dir) {
        touch_ready_marker(&entry_dir, key_hex);
        return entry_dir;
    }

    fs::create_dir_all(root).expect("create pack cache root");
    let lock = key_lock(key_hex);
    let _in_proc = lock.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = lock_key_exclusive(root, key_hex);

    if is_valid(&entry_dir) {
        touch_ready_marker(&entry_dir, key_hex);
        return entry_dir;
    }

    // Any existing entry at `entry_dir` failed validation while we hold the exclusive lock:
    // move it aside cleanly so recovery can re-cook without panicking forever.
    if entry_dir.exists() {
        move_aside_corrupt_entry(root, key_hex, &entry_dir);
    }

    sweep_stale_staging_dirs(root, Some(key_hex));

    let stage_dir = root.join(format!(
        ".tmp-{key_hex}-{}-{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    super::remove_dir_if_exists(&stage_dir);
    fs::create_dir_all(&stage_dir).expect("create pack cache staging dir");

    populate(&stage_dir);

    let mut ready = File::create(stage_dir.join(".ready")).expect("create .ready marker");
    ready
        .write_all(format!("{key_hex}\n").as_bytes())
        .expect("write .ready marker");
    ready.sync_all().expect("sync .ready marker");

    if !is_valid(&stage_dir) {
        super::remove_dir_if_exists(&stage_dir);
        panic!("staged dual pack failed self-verification before publish");
    }

    if let Err(err) = fs::rename(&stage_dir, &entry_dir) {
        if is_valid(&entry_dir) {
            super::remove_dir_if_exists(&stage_dir);
        } else {
            move_aside_corrupt_entry(root, key_hex, &entry_dir);
            if let Err(retry_err) = fs::rename(&stage_dir, &entry_dir) {
                super::remove_dir_if_exists(&stage_dir);
                panic!(
                    "atomic pack cache publish failed ({} -> {}): {err}; retry: {retry_err}",
                    stage_dir.display(),
                    entry_dir.display()
                );
            }
        }
    }

    evict_oldest_entries(root, max_entries, key_hex);
    entry_dir
}

#[test]
fn pack_cache_key_invalidates_on_options_and_version_and_requires_ready_marker() {
    use gemdota2_assets::{DESCRIPTOR_VERSION, PACK_VERSION, Tier};
    use gemdota2_cooker::{COOK_FINGERPRINT, HeroSelection, MapChoice, cook_cache_key_with};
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

    let rules_id = [0x42_u8; 32];
    let opts = CookOptions::for_map(
        dota.clone(),
        MapChoice::Dota,
        HeroSelection::List(vec!["hero_a".into(), "hero_b".into()]),
    );
    let k0 = cook_cache_key_with(
        &opts,
        PACK_VERSION,
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("base key");
    let mut opts_mips = opts.clone();
    opts_mips.skip_mips = 1;
    let k_mips = cook_cache_key_with(
        &opts_mips,
        PACK_VERSION,
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("skip_mips key");
    let mut opts_tier = opts.clone();
    opts_tier.tier = Tier::Etc2;
    let k_tier = cook_cache_key_with(
        &opts_tier,
        PACK_VERSION,
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("tier key");
    let k_pack_ver = cook_cache_key_with(
        &opts,
        PACK_VERSION.wrapping_add(1),
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("pack version key");
    let k_desc_ver = cook_cache_key_with(
        &opts,
        PACK_VERSION,
        DESCRIPTOR_VERSION.wrapping_add(1),
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("descriptor version key");
    let mut alt_fp = COOK_FINGERPRINT;
    alt_fp[0] ^= 0xff;
    let k_fp = cook_cache_key_with(&opts, PACK_VERSION, DESCRIPTOR_VERSION, alt_fp, rules_id)
        .expect("cooker fingerprint key");
    let mut alt_rules = rules_id;
    alt_rules[0] ^= 0xff;
    let k_rules = cook_cache_key_with(
        &opts,
        PACK_VERSION,
        DESCRIPTOR_VERSION,
        COOK_FINGERPRINT,
        alt_rules,
    )
    .expect("rules BUILD_ID key");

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
            k0 != k_rules,
            !is_ready_dual_pack(&incomplete),
        ),
        Expected::contract(
            "pack cache key invalidates on options/pack_version/descriptor_version/cook_fingerprint/rules_build_id and rejects dirs without .ready",
            (true, true, true, true, true, true, true),
        ),
    );
    super::remove_dir_if_exists(&tmp);
}

#[test]
fn pack_cache_sweeps_stale_tmp_recovers_corrupt_and_evicts_oldest() {
    use gemdota2_testkit::{Expected, expect};
    use std::time::Duration;

    let tmp = env::temp_dir().join(format!(
        "gemdota2_pack_cache_maint_{}_{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    super::remove_dir_if_exists(&tmp);
    fs::create_dir_all(&tmp).expect("create temp cache root");

    // 1. Stale .tmp-* sweep removes unlocked staging dirs and preserves actively locked ones.
    let stale_tmp = tmp.join(".tmp-stalekey-99999-1");
    let active_tmp = tmp.join(".tmp-activekey-99999-2");
    fs::create_dir_all(&stale_tmp).expect("create stale tmp");
    fs::create_dir_all(&active_tmp).expect("create active tmp");
    let active_flock = lock_key_exclusive(&tmp, "activekey");
    sweep_stale_staging_dirs(&tmp, None);
    let stale_swept = !stale_tmp.exists();
    let active_kept = active_tmp.exists();
    drop(active_flock);

    // 2. Corrupt published entry is moved aside and re-populated cleanly without panicking.
    let corrupt_key = "corruptkey";
    let corrupt_dir = tmp.join(corrupt_key);
    fs::create_dir_all(&corrupt_dir).expect("create corrupt entry");
    fs::write(corrupt_dir.join(".ready"), b"corrupt\n").expect("write corrupt .ready");
    let is_synthetic_valid = |d: &Path| d.join(".ready").is_file() && d.join("ok.bin").is_file();
    let recovered = ensure_entry_in(&tmp, corrupt_key, 16, is_synthetic_valid, |stage| {
        fs::write(stage.join("ok.bin"), b"valid").expect("write synthetic payload");
    });
    let corrupt_recovered = recovered == corrupt_dir && is_synthetic_valid(&corrupt_dir);

    // 3. Bounded eviction keeps exactly the 8 newest entries ordered by .ready mtime.
    let evict_root = tmp.join("evict");
    fs::create_dir_all(&evict_root).expect("create evict root");
    for idx in 0..10_u64 {
        let dir = evict_root.join(format!("entry_{idx:02}"));
        fs::create_dir_all(&dir).expect("create entry dir");
        let ready = File::create(dir.join(".ready")).expect("create .ready");
        ready
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + idx * 10))
            .expect("set deterministic .ready mtime");
    }
    evict_oldest_entries(&evict_root, MAX_CACHE_ENTRIES, "entry_09");
    let mut survivors: Vec<String> = fs::read_dir(&evict_root)
        .expect("read evict root")
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    survivors.sort();

    expect(
        (stale_swept, active_kept, corrupt_recovered, survivors),
        Expected::contract(
            "pack cache sweeps stale .tmp-* dirs, preserves locked .tmp-*, recovers corrupt entries, and keeps the 8 newest entries by .ready mtime",
            (
                true,
                true,
                true,
                vec![
                    "entry_02".to_owned(),
                    "entry_03".to_owned(),
                    "entry_04".to_owned(),
                    "entry_05".to_owned(),
                    "entry_06".to_owned(),
                    "entry_07".to_owned(),
                    "entry_08".to_owned(),
                    "entry_09".to_owned(),
                ],
            ),
        ),
    );
    super::remove_dir_if_exists(&tmp);
}
