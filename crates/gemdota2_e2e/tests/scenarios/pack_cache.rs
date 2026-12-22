//! Shared content-addressed reusable Pack v13 store cache for `gemdota2_e2e`.
//!
//! Eliminates repeated pack cooks across test binaries and processes by storing a single
//! unified Pack v13 CAS store (`current.json`, `roots/<b3>.gd2m`, `blobs/<b3>.gd2b`) under
//! `GEMDOTA_PACK_CACHE` (or `$CARGO_TARGET_DIR/gemdota2-pack-cache`), keyed by
//! `BLAKE3(COOK_FINGERPRINT || dotaoss_core::BUILD_ID || FORMAT_VERSION || SCHEMA_VERSION || SCHEMA_SHAPE || canonical CookOptions || DOTA_DIR steam.inf & pak01_dir.vpk)`
//! and published atomically under a per-key cross-process `flock` via a same-filesystem
//! temp dir + `.ready` marker + rename, with stale `.tmp-*` sweep, corrupt-entry recovery,
//! and bounded eviction.
use gemdota2_assets::{Cache, Pack};
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
use gemdota2_assets::{Completion, Request};
use gemdota2_client::Client;
use gemdota2_cooker::{CookOptions, cook_cache_key_hex, cook_pack};
use gemdota2_engine::api::Instant;
#[cfg(feature = "render")]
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
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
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
    fs::{self, File, OpenOptions, TryLockError},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

// Bounded by both entry count and total disk bytes (env-overridable via
// `GEMDOTA_PACK_CACHE_MAX_BYTES`); holds a full scenario pack set with headroom
// while preventing LRU thrashing and unbounded cache growth.
const MAX_CACHE_ENTRIES: usize = 64;
const DEFAULT_MAX_CACHE_BYTES: u64 = 16 << 30;
const MAX_CONCURRENT_COOKS: usize = 2;

// A full cold suite cooks its packs two at a time in under three minutes, and a loaded host is
// several times slower. Waiting longer than this means the lock holder is stuck.
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(15 * 60);
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_PUBLISH_ATTEMPTS: u32 = 3;

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

struct CookPermit {
    state: &'static (Mutex<usize>, Condvar),
}

impl Drop for CookPermit {
    fn drop(&mut self) {
        let mut avail = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *avail += 1;
        self.state.1.notify_one();
    }
}

fn cook_permit() -> CookPermit {
    static COOK_SEM: OnceLock<(Mutex<usize>, Condvar)> = OnceLock::new();
    let sem = COOK_SEM.get_or_init(|| (Mutex::new(MAX_CONCURRENT_COOKS), Condvar::new()));
    let mut avail = sem.0.lock().unwrap_or_else(|e| e.into_inner());
    while *avail == 0 {
        avail = sem.1.wait(avail).unwrap_or_else(|e| e.into_inner());
    }
    *avail -= 1;
    CookPermit { state: sem }
}

fn max_cache_bytes() -> u64 {
    env::var("GEMDOTA_PACK_CACHE_MAX_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_MAX_CACHE_BYTES)
}

fn leased_files() -> &'static Mutex<BTreeMap<PathBuf, File>> {
    static LEASES: OnceLock<Mutex<BTreeMap<PathBuf, File>>> = OnceLock::new();
    LEASES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn has_process_lease(root: &Path, key: &str) -> bool {
    let path = lock_file_path(root, key);
    leased_files()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&path)
}

fn store_process_lease(root: &Path, key: &str, file: File) {
    let path = lock_file_path(root, key);
    leased_files()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path, file);
}

fn release_process_lease(root: &Path, key: &str) {
    let path = lock_file_path(root, key);
    leased_files()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&path);
}

#[derive(Clone, Copy, Debug)]
enum LockMode {
    Shared,
    Exclusive,
}

/// Take the per-key cross-process `flock`, giving up with a specific error after polling for
/// `limit`.
fn lock_key_within(
    root: &Path,
    key: &str,
    mode: LockMode,
    limit: Duration,
) -> Result<File, String> {
    let path = lock_file_path(root, key);
    let file = open_lock_file(root, key)
        .map_err(|err| format!("open pack cache lock {}: {err}", path.display()))?;
    let mut polls_left = limit.as_millis() / LOCK_POLL_INTERVAL.as_millis();
    loop {
        let attempt = match mode {
            LockMode::Shared => file.try_lock_shared(),
            LockMode::Exclusive => file.try_lock(),
        };
        match attempt {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if polls_left > 0 => {
                polls_left -= 1;
                std::thread::sleep(LOCK_POLL_INTERVAL);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "timed out after {}s waiting for the {mode:?} pack cache lock {}",
                    limit.as_secs(),
                    path.display()
                ));
            }
            Err(TryLockError::Error(err)) => {
                return Err(format!(
                    "take the {mode:?} pack cache lock {}: {err}",
                    path.display()
                ));
            }
        }
    }
}

fn lock_key_shared(root: &Path, key: &str) -> File {
    lock_key_within(root, key, LockMode::Shared, LOCK_WAIT_LIMIT).unwrap_or_else(|e| panic!("{e}"))
}

fn lock_key_exclusive(root: &Path, key: &str) -> File {
    lock_key_within(root, key, LockMode::Exclusive, LOCK_WAIT_LIMIT)
        .unwrap_or_else(|e| panic!("{e}"))
}

fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0_u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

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

/// Verify that `dir` contains a complete, `.ready`-marked, BLAKE3-valid Pack v13 CAS store
/// (`current.json`, `roots/<b3>.gd2m`, `blobs/<b3>.gd2b`).
pub(super) fn is_ready_dual_pack(dir: &Path) -> bool {
    dir.join(".ready").is_file()
        && dir.join("current.json").is_file()
        && Cache::new(dir).open_current().is_ok()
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

/// Evict the oldest ready pack-cache entries beyond `max_entries` or `max_bytes` ordered
/// by `.ready` mtime, skipping `protect_key` and any entry whose shared or exclusive lock
/// is currently held.
fn evict_oldest_entries(root: &Path, max_entries: usize, max_bytes: u64, protect_key: &str) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut ready_dirs: Vec<(std::time::SystemTime, String, PathBuf, u64)> = Vec::new();
    let mut total_bytes = 0_u64;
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
        let bytes = dir_size_bytes(&path);
        total_bytes = total_bytes.saturating_add(bytes);
        ready_dirs.push((mtime, name, path, bytes));
    }
    if ready_dirs.len() <= max_entries && total_bytes <= max_bytes {
        return;
    }
    ready_dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut remaining = ready_dirs.len();
    for (_, key, path, bytes) in ready_dirs {
        if remaining <= max_entries && total_bytes <= max_bytes {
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
        total_bytes = total_bytes.saturating_sub(bytes);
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

/// Open a cached (or freshly atomically cooked) unified Pack v13 CAS store ready for
/// native `Cache::load` and browser HTTP 200 (`current.json` / `roots/` / `blobs/`) reads.
pub(super) fn open_cached_pack(options: &CookOptions) -> (PathBuf, Cache, Arc<Pack>) {
    let dir = ensure_dual_pack(options);
    let cache = Cache::new(&dir);
    let pack = cache
        .open_current()
        .expect("open verified cached Pack v13 store");
    (dir, cache, Arc::new(pack))
}

fn ensure_dual_pack_in(root: &Path, options: &CookOptions) -> PathBuf {
    let key_hex = cook_cache_key_hex(options).expect("compute content-addressed pack cache key");
    ensure_entry_in(
        root,
        &key_hex,
        MAX_CACHE_ENTRIES,
        max_cache_bytes(),
        is_ready_dual_pack,
        |stage_dir| {
            let report = cook_pack(options).expect("cook Pack v13 CAS store");
            let stage_cache = Cache::new(stage_dir);
            stage_cache
                .store_encoded(&report.cooked.store)
                .expect("store unified Pack v13 CAS store");
        },
    )
}

fn ensure_entry_in(
    root: &Path,
    key_hex: &str,
    max_entries: usize,
    max_bytes: u64,
    is_valid: impl Fn(&Path) -> bool,
    populate: impl Fn(&Path),
) -> PathBuf {
    let entry_dir = root.join(key_hex);
    fs::create_dir_all(root).expect("create pack cache root");

    let lock = key_lock(key_hex);
    let _in_proc = lock.lock().unwrap_or_else(|e| e.into_inner());

    // `flock` cannot turn an exclusive lock into a shared one atomically, so another process may
    // evict an entry between its publication and the lease. Leasing therefore always validates
    // under the shared lock, and publishes again when the entry is gone.
    let mut published = 0;
    while !lease_valid_entry(root, key_hex, &entry_dir, &is_valid) {
        if published == MAX_PUBLISH_ATTEMPTS {
            panic!(
                "pack cache entry {} was evicted after each of {published} publications",
                entry_dir.display()
            );
        }
        // This process's own shared lease would block its exclusive lock.
        release_process_lease(root, key_hex);
        let _flock = lock_key_exclusive(root, key_hex);
        if !is_valid(&entry_dir) {
            publish_entry(root, key_hex, &entry_dir, &is_valid, &populate);
        }
        published += 1;
    }
    if published > 0 {
        evict_oldest_entries(root, max_entries, max_bytes, key_hex);
    }
    entry_dir
}

/// Hold a shared lease on `entry_dir` for the process lifetime if the entry validates under it,
/// so no concurrent eviction pass can remove an in-use pack.
fn lease_valid_entry(
    root: &Path,
    key_hex: &str,
    entry_dir: &Path,
    is_valid: impl Fn(&Path) -> bool,
) -> bool {
    let new_lease = (!has_process_lease(root, key_hex)).then(|| lock_key_shared(root, key_hex));
    if !is_valid(entry_dir) {
        return false;
    }
    if let Some(shared) = new_lease {
        store_process_lease(root, key_hex, shared);
    }
    touch_ready_marker(entry_dir, key_hex);
    true
}

/// Populate, verify and atomically publish `entry_dir`. The caller holds the exclusive lock.
fn publish_entry(
    root: &Path,
    key_hex: &str,
    entry_dir: &Path,
    is_valid: impl Fn(&Path) -> bool,
    populate: impl Fn(&Path),
) {
    // Any existing entry at `entry_dir` failed validation while we hold the exclusive lock:
    // move it aside cleanly so recovery can re-cook without panicking forever.
    if entry_dir.exists() {
        move_aside_corrupt_entry(root, key_hex, entry_dir);
    }

    sweep_stale_staging_dirs(root, Some(key_hex));

    let stage_dir = root.join(format!(
        ".tmp-{key_hex}-{}-{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    super::remove_dir_if_exists(&stage_dir);
    fs::create_dir_all(&stage_dir).expect("create pack cache staging dir");

    {
        let _cook = cook_permit();
        populate(&stage_dir);
    }

    let mut ready = File::create(stage_dir.join(".ready")).expect("create .ready marker");
    ready
        .write_all(format!("{key_hex}\n").as_bytes())
        .expect("write .ready marker");
    ready.sync_all().expect("sync .ready marker");

    if !is_valid(&stage_dir) {
        super::remove_dir_if_exists(&stage_dir);
        panic!("staged dual pack failed self-verification before publish");
    }

    if let Err(err) = fs::rename(&stage_dir, entry_dir) {
        if is_valid(entry_dir) {
            super::remove_dir_if_exists(&stage_dir);
        } else {
            move_aside_corrupt_entry(root, key_hex, entry_dir);
            if let Err(retry_err) = fs::rename(&stage_dir, entry_dir) {
                super::remove_dir_if_exists(&stage_dir);
                panic!(
                    "atomic pack cache publish failed ({} -> {}): {err}; retry: {retry_err}",
                    stage_dir.display(),
                    entry_dir.display()
                );
            }
        }
    }
}

#[test]
fn pack_cache_key_invalidates_on_options_and_version_and_requires_ready_marker() {
    use gemdota2_assets::{FORMAT_VERSION, SCHEMA_SHAPE, SCHEMA_VERSION, Tier};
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
        FORMAT_VERSION,
        SCHEMA_VERSION,
        SCHEMA_SHAPE,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("base key");
    let mut opts_mips = opts.clone();
    opts_mips.skip_mips = 1;
    let k_mips = cook_cache_key_with(
        &opts_mips,
        FORMAT_VERSION,
        SCHEMA_VERSION,
        SCHEMA_SHAPE,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("skip_mips key");
    let mut opts_tier = opts.clone();
    opts_tier.tier = Tier::Etc2;
    let k_tier = cook_cache_key_with(
        &opts_tier,
        FORMAT_VERSION,
        SCHEMA_VERSION,
        SCHEMA_SHAPE,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("tier key");
    let k_fmt_ver = cook_cache_key_with(
        &opts,
        FORMAT_VERSION.wrapping_add(1),
        SCHEMA_VERSION,
        SCHEMA_SHAPE,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("format version key");
    let k_schema_ver = cook_cache_key_with(
        &opts,
        FORMAT_VERSION,
        SCHEMA_VERSION.wrapping_add(1),
        SCHEMA_SHAPE,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("schema version key");
    let mut alt_shape = SCHEMA_SHAPE;
    alt_shape[0] ^= 0xff;
    let k_shape = cook_cache_key_with(
        &opts,
        FORMAT_VERSION,
        SCHEMA_VERSION,
        alt_shape,
        COOK_FINGERPRINT,
        rules_id,
    )
    .expect("schema shape key");
    let mut alt_fp = COOK_FINGERPRINT;
    alt_fp[0] ^= 0xff;
    let k_fp = cook_cache_key_with(
        &opts,
        FORMAT_VERSION,
        SCHEMA_VERSION,
        SCHEMA_SHAPE,
        alt_fp,
        rules_id,
    )
    .expect("cooker fingerprint key");
    let mut alt_rules = rules_id;
    alt_rules[0] ^= 0xff;
    let k_rules = cook_cache_key_with(
        &opts,
        FORMAT_VERSION,
        SCHEMA_VERSION,
        SCHEMA_SHAPE,
        COOK_FINGERPRINT,
        alt_rules,
    )
    .expect("rules BUILD_ID key");

    // Incomplete directory without .ready marker must never be treated as a cache hit.
    let incomplete = tmp.join("incomplete");
    fs::create_dir_all(&incomplete).expect("create incomplete dir");
    fs::write(incomplete.join("current.json"), b"{}").expect("stub current.json");

    expect(
        (
            k0 != k_mips,
            k0 != k_tier,
            k0 != k_fmt_ver,
            k0 != k_schema_ver,
            k0 != k_shape,
            k0 != k_fp,
            k0 != k_rules,
            !is_ready_dual_pack(&incomplete),
        ),
        Expected::contract(
            "pack cache key invalidates on options/format/schema/shape/cook_fingerprint/rules_build_id and rejects dirs without .ready",
            (true, true, true, true, true, true, true, true),
        ),
    );
    super::remove_dir_if_exists(&tmp);
}

#[test]
fn pack_cache_sweeps_stale_tmp_recovers_corrupt_and_evicts_oldest() {
    use gemdota2_testkit::{Expected, expect};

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
    let recovered = ensure_entry_in(
        &tmp,
        corrupt_key,
        16,
        DEFAULT_MAX_CACHE_BYTES,
        is_synthetic_valid,
        |stage| {
            fs::write(stage.join("ok.bin"), b"valid").expect("write synthetic payload");
        },
    );
    let corrupt_recovered = recovered == corrupt_dir && is_synthetic_valid(&corrupt_dir);
    release_process_lease(&tmp, corrupt_key);

    // 3. Bounded count eviction keeps the 8 newest unleased entries while preserving an actively
    //    shared-leased older entry (entry_00) and skipping it for the next-oldest unleased one.
    let evict_root = tmp.join("evict");
    fs::create_dir_all(&evict_root).expect("create evict root");
    for idx in 0..10_u64 {
        let dir = evict_root.join(format!("entry_{idx:02}"));
        fs::create_dir_all(&dir).expect("create entry dir");
        fs::write(dir.join("payload.bin"), vec![0u8; 4096]).expect("write entry payload");
        let ready = File::create(dir.join(".ready")).expect("create .ready");
        ready
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + idx * 10))
            .expect("set deterministic .ready mtime");
    }
    let shared_lease_00 = lock_key_shared(&evict_root, "entry_00");
    evict_oldest_entries(&evict_root, 8, u64::MAX, "entry_09");
    let mut survivors: Vec<String> = fs::read_dir(&evict_root)
        .expect("read evict root")
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    survivors.sort();
    drop(shared_lease_00);

    // 4. Byte-budget eviction trims oldest unleased entries even when count is below max_entries.
    let bytes_root = tmp.join("evict_bytes");
    fs::create_dir_all(&bytes_root).expect("create byte-evict root");
    for idx in 0..4_u64 {
        let dir = bytes_root.join(format!("blob_{idx:02}"));
        fs::create_dir_all(&dir).expect("create blob dir");
        fs::write(dir.join("data.bin"), vec![1u8; 10_000]).expect("write 10 KB payload");
        let ready = File::create(dir.join(".ready")).expect("create .ready");
        ready
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + idx * 10))
            .expect("set .ready mtime");
    }
    evict_oldest_entries(&bytes_root, 64, 22_000, "blob_03");
    let mut byte_survivors: Vec<String> = fs::read_dir(&bytes_root)
        .expect("read byte-evict root")
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    byte_survivors.sort();

    expect(
        (
            stale_swept,
            active_kept,
            corrupt_recovered,
            survivors,
            byte_survivors,
        ),
        Expected::contract(
            "pack cache sweeps stale .tmp-* dirs, preserves locked .tmp-* and shared-leased entries, recovers corrupt entries, and enforces both count and byte-budget eviction",
            (
                true,
                true,
                true,
                vec![
                    "entry_00".to_owned(),
                    "entry_03".to_owned(),
                    "entry_04".to_owned(),
                    "entry_05".to_owned(),
                    "entry_06".to_owned(),
                    "entry_07".to_owned(),
                    "entry_08".to_owned(),
                    "entry_09".to_owned(),
                ],
                vec!["blob_02".to_owned(), "blob_03".to_owned()],
            ),
        ),
    );
    super::remove_dir_if_exists(&tmp);
}

#[test]
fn pack_cache_republishes_entry_evicted_between_publication_and_lease() {
    use gemdota2_testkit::{Expected, expect};
    use std::cell::Cell;

    let tmp = env::temp_dir().join(format!(
        "gemdota2_pack_cache_handover_{}_{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    super::remove_dir_if_exists(&tmp);

    let key = "handoverkey";
    let entry = tmp.join(key);
    let publications = Cell::new(0_u32);
    let evicted = Cell::new(false);
    let leased = ensure_entry_in(
        &tmp,
        key,
        16,
        DEFAULT_MAX_CACHE_BYTES,
        |dir| {
            // The first look at the published entry stands in for another process that won the
            // exclusive lock in the handover window and evicted it.
            if dir == entry && dir.exists() && !evicted.replace(true) {
                super::remove_dir_if_exists(&entry);
            }
            dir.join(".ready").is_file() && dir.join("ok.bin").is_file()
        },
        |stage| {
            publications.set(publications.get() + 1);
            fs::write(stage.join("ok.bin"), b"valid").expect("write synthetic payload");
        },
    );
    let entry_is_leased = has_process_lease(&tmp, key)
        && lock_key_within(&tmp, key, LockMode::Exclusive, Duration::ZERO).is_err();
    let entry_survived = leased == entry && entry.join("ok.bin").is_file();
    release_process_lease(&tmp, key);
    super::remove_dir_if_exists(&tmp);

    expect(
        (publications.get(), entry_survived, entry_is_leased),
        Expected::contract(
            "an entry evicted between publication and lease is published once more and then leased",
            (2, true, true),
        ),
    );
}

#[test]
fn pack_cache_lock_wait_is_bounded_and_names_the_contended_lock() {
    use gemdota2_testkit::{Expected, expect};

    let tmp = env::temp_dir().join(format!(
        "gemdota2_pack_cache_lock_{}_{}",
        std::process::id(),
        STAGE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    super::remove_dir_if_exists(&tmp);
    fs::create_dir_all(&tmp).expect("create temp cache root");

    let holder = lock_key_exclusive(&tmp, "busykey");
    let contended = [LockMode::Shared, LockMode::Exclusive].map(|mode| {
        lock_key_within(&tmp, "busykey", mode, Duration::ZERO)
            .expect_err("the lock is held exclusively")
            .replace(&tmp.display().to_string(), "<root>")
    });
    drop(holder);
    let free_again = lock_key_within(&tmp, "busykey", LockMode::Exclusive, Duration::ZERO).is_ok();
    super::remove_dir_if_exists(&tmp);

    expect(
        (contended, free_again),
        Expected::contract(
            "a contended pack cache lock fails after its limit with the mode and path, and is free once released",
            (
                [
                    "timed out after 0s waiting for the Shared pack cache lock <root>/busykey.lock"
                        .to_owned(),
                    "timed out after 0s waiting for the Exclusive pack cache lock <root>/busykey.lock"
                        .to_owned(),
                ],
                true,
            ),
        ),
    );
}
