//! A directory of cooked packs that the tests and benchmarks of many checkouts share.
//!
//! Each pack is a store of its own (`current.json`, `roots/`, `blobs/`) in a directory named by its
//! key ([`cook_cache_key_hex`]). It is made beside the others and renamed into place under an
//! exclusive `flock` on `<key>.lock`; whoever uses it holds a shared one until the process ends.
//! `.ready` marks a whole pack, and its date tells when the pack was last used. Whoever adds a pack
//! removes those that were not used for longest, as [`Limits`] say, but never a locked one.
use crate::{
    CookOptions, Error, HeroSelection, MapChoice, Result, codec::encoder_stamp, cook_cache_key_hex,
    cook_pack, store_pack, store_pack_with_encoder,
};
use gemdota_assets::{Cache, Codec, Tier};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, TryLockError},
    io::{self, ErrorKind},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    process,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};

const READY: &str = ".ready";
/// Where packs of all heroes and maps lie in the cache, apart from the small ones of scenarios.
pub const FULL_PACKS: &str = "v14-g45";
const MAX_CONCURRENT_COOKS: usize = 2;
/// A full cold suite cooks its packs two at a time in under three minutes, and a loaded host is
/// several times slower. Waiting longer than this means the lock holder is stuck.
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(15 * 60);
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_PUBLISH_ATTEMPTS: u32 = 3;

/// What a cache may keep. The least recently used packs beyond any of the first two limits go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub packs: usize,
    pub bytes: u64,
    /// Packs that were used within this time stay whatever the other limits say.
    pub spared: Duration,
}

impl Limits {
    /// For packs of single scenarios. A run of all scenarios uses some fifteen, 4.4 GiB together.
    /// `GEMDOTA_PACK_CACHE_MAX_BYTES` sets another size.
    #[must_use]
    pub fn scoped() -> Self {
        Self {
            packs: 64,
            bytes: number("GEMDOTA_PACK_CACHE_MAX_BYTES").unwrap_or(16 << 30),
            spared: Duration::ZERO,
        }
    }

    /// For packs of all heroes, of 1 to 2 GiB each. `GEMDOTA_PACK_CACHE_FULL_PACKS` and
    /// `GEMDOTA_PACK_CACHE_FULL_MAX_BYTES` set another number and size.
    #[must_use]
    pub fn full() -> Self {
        let packs = number("GEMDOTA_PACK_CACHE_FULL_PACKS");
        Self {
            packs: packs.map_or(8, |packs| usize::try_from(packs).unwrap_or(usize::MAX)),
            bytes: number("GEMDOTA_PACK_CACHE_FULL_MAX_BYTES").unwrap_or(25 << 30),
            spared: Duration::from_secs(60 * 60),
        }
    }
}

fn number(variable: &str) -> Option<u64> {
    let value = env::var(variable).ok()?.trim().parse().ok()?;
    (value > 0).then_some(value)
}

/// `GEMDOTA_PACK_CACHE`, or `gemdota-pack-cache` in the target directory.
#[must_use]
pub fn default_root() -> PathBuf {
    let set = |name| env::var_os(name).filter(|value| !value.is_empty());
    if let Some(root) = set("GEMDOTA_PACK_CACHE") {
        return PathBuf::from(root);
    }
    let target = set("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into());
    // A test runs in the directory of its crate, and a relative path is one of the checkout.
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    checkout.join(target).join("gemdota-pack-cache")
}

/// The pack of all heroes, units and both maps. Scenarios of single heroes and the test of the
/// budgets share it.
#[derive(Clone, Debug)]
pub struct Roster {
    pub directory: PathBuf,
    /// Known only while a pack is cooked, and so kept beside it.
    pub uncovered_lookup_roots: usize,
}

/// Reuse that pack or cook it, which takes a minute, 5 GB of memory and 2.5 GB of disk.
pub fn roster(dota_dir: PathBuf) -> Result<Roster> {
    const UNCOVERED: &str = "uncovered_lookup_roots";
    let mut options = CookOptions::for_map(dota_dir, MapChoice::Dota, HeroSelection::All);
    options.tier = Tier::Bc;
    options.codec = Codec::Zstd;
    options.skip_mips = 0;
    options.include_all_units = true;
    options.include_world = true;
    options.include_demo_map = true;
    options.include_hud = true;
    options.include_particles = true;
    options.include_audio = true;
    let uncovered = |directory: &Path| -> Option<usize> {
        let text = fs::read_to_string(directory.join(UNCOVERED)).ok()?;
        text.trim().parse().ok()
    };
    let packs = PackCache::new(default_root().join(FULL_PACKS), Limits::full());
    let directory = packs.entry(
        &cook_cache_key_hex(&options)?,
        |directory| is_ready_pack(directory) && uncovered(directory).is_some(),
        |stage| {
            let report = cook_pack(&options)?;
            store_pack(&Cache::new(stage), report.cooked.complete()?)?;
            let uncovered = report.audit.uncovered_lookup_roots.to_string();
            Ok(fs::write(stage.join(UNCOVERED), uncovered)?)
        },
    )?;
    let uncovered_lookup_roots = uncovered(&directory).expect("an entry that was valid");
    Ok(Roster {
        directory,
        uncovered_lookup_roots,
    })
}

/// A pack that has gone or, in a rehearsal, would go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evicted {
    pub key: String,
    pub bytes: u64,
}

pub struct PackCache {
    root: PathBuf,
    limits: Limits,
}

impl PackCache {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, limits: Limits) -> Self {
        Self {
            root: root.into(),
            limits,
        }
    }

    /// The directory of the pack that `options` describe, which is cooked if it is not there. The
    /// pack stays until this process ends.
    pub fn pack(&self, options: &CookOptions) -> Result<PathBuf> {
        let key = cook_cache_key_hex(options)?;
        self.entry(&key, is_ready_pack, |stage| {
            let mut staged = options.clone();
            staged.stream_to_cache = Some(stage.to_path_buf());
            let stamp = encoder_stamp(staged.codec, staged.zstd_level);
            store_pack_with_encoder(
                &Cache::new(stage),
                cook_pack(&staged)?.cooked.complete()?,
                Some(&stamp),
            )?;
            Ok(())
        })
    }

    /// The directory of `key`, which `populate` fills if it is not there or `is_valid` refuses it.
    pub fn entry(
        &self,
        key: &str,
        is_valid: impl Fn(&Path) -> bool,
        populate: impl Fn(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        if !names_a_pack(key) {
            return Err(Error::PackCache(format!("{key:?} cannot name a pack")));
        }
        let directory = self.root.join(key);
        fs::create_dir_all(&self.root)?;
        let turn = self.turn(key);
        let _turn = lock(&turn);

        // `flock` cannot turn an exclusive lock into a shared one atomically, so another process may
        // evict an entry between its publication and the lease. Leasing therefore always validates
        // under the shared lock, and publishes again when the entry is gone.
        let mut published = 0;
        while !self.lease(key, &is_valid)? {
            if published == MAX_PUBLISH_ATTEMPTS {
                return Err(Error::PackCache(format!(
                    "{} was evicted after each of {published} publications",
                    directory.display()
                )));
            }
            // This process's own shared lease would block its exclusive lock.
            self.release(key);
            let _lock = self.lock_within(key, LockMode::Exclusive, LOCK_WAIT_LIMIT)?;
            if !is_valid(&directory) {
                self.publish(key, &is_valid, &populate)?;
            }
            published += 1;
        }
        if published > 0 {
            self.evict()?;
        }
        Ok(directory)
    }

    /// Hold a shared lock on an entry for the life of the process if it is valid under it.
    fn lease(&self, key: &str, is_valid: impl Fn(&Path) -> bool) -> Result<bool> {
        let path = self.lock_path(key);
        let held = lock(leases()).contains_key(&path);
        let new = (!held).then(|| self.lock_within(key, LockMode::Shared, LOCK_WAIT_LIMIT));
        let new = new.transpose()?;
        let directory = self.root.join(key);
        if !is_valid(&directory) {
            return Ok(false);
        }
        if let Some(file) = new {
            lock(leases()).insert(path, file);
        }
        // Written again for its date: the pack is in use.
        fs::write(directory.join(READY), format!("{key}\n"))?;
        Ok(true)
    }

    fn release(&self, key: &str) {
        lock(leases()).remove(&self.lock_path(key));
    }

    /// Fill, verify and rename an entry into place. The caller holds the exclusive lock.
    fn publish(
        &self,
        key: &str,
        is_valid: impl Fn(&Path) -> bool,
        populate: impl Fn(&Path) -> Result<()>,
    ) -> Result<()> {
        self.sweep(Some(key))?;
        // Whatever is there has failed validation under the exclusive lock.
        self.discard(key, "corrupt")?;
        let stage = self.aside(key, "tmp");
        fs::create_dir_all(&stage)?;
        {
            let _permit = CookPermit::acquire();
            populate(&stage)?;
        }
        let ready = stage.join(READY);
        fs::write(&ready, format!("{key}\n"))?;
        File::open(&ready)?.sync_all()?;
        if !is_valid(&stage) {
            fs::remove_dir_all(&stage)?;
            return Err(Error::PackCache(format!(
                "what was made for {key} is no valid entry"
            )));
        }
        fs::rename(&stage, self.root.join(key))?;
        Ok(())
    }

    /// Remove what processes that died have left half made or half removed.
    fn sweep(&self, held: Option<&str>) -> Result<()> {
        for path in self.children()? {
            let name = path.file_name().and_then(|name| name.to_str());
            let Some(key) = name.and_then(key_aside) else {
                continue;
            };
            if held == Some(key) {
                remove(&path)?;
            } else if let Some(_lock) = self.try_lock(key) {
                remove(&path)?;
            }
        }
        Ok(())
    }

    /// Remove the packs beyond the limits that nobody uses.
    pub fn evict(&self) -> Result<Vec<Evicted>> {
        if !self.root.is_dir() {
            return Ok(Vec::new());
        }
        // One at a time, so that two do not both remove what is too much for one. Its new date is
        // the time by the clock that the dates of the packs come from.
        let clock = File::create(self.root.join(".evicting"))?;
        clock.lock()?;
        let now = clock.metadata()?.modified()?;
        self.beyond_limits(now, |key| {
            let Some(_lock) = self.try_lock(key) else {
                return Ok(false);
            };
            self.discard(key, "evict")?;
            Ok(true)
        })
    }

    /// The packs that [`Self::evict`] would remove now. It writes nothing, so the cache may be
    /// somebody else's.
    pub fn rehearse(&self) -> Result<Vec<Evicted>> {
        if !self.root.is_dir() {
            return Ok(Vec::new());
        }
        // A new pipe has the date that a new file would have, and is in no directory.
        let (pipe, _) = io::pipe()?;
        let now = File::from(OwnedFd::from(pipe)).metadata()?.modified()?;
        self.beyond_limits(now, |key| Ok(self.is_unused(key)))
    }

    /// The least recently used packs beyond the limits that `goes` says yes to.
    fn beyond_limits(
        &self,
        now: SystemTime,
        goes: impl Fn(&str) -> Result<bool>,
    ) -> Result<Vec<Evicted>> {
        let mut packs = Vec::new();
        for path in self.children()? {
            let key = path.file_name().and_then(|name| name.to_str());
            let used = fs::metadata(path.join(READY)).and_then(|ready| ready.modified());
            if let (Some(key), Ok(used)) = (key, used)
                && !key.starts_with('.')
            {
                packs.push((used, key.to_owned(), size(&path)));
            }
        }
        packs.sort();
        let mut left = packs.len();
        let mut bytes: u64 = packs.iter().map(|(_, _, size)| size).sum();
        let mut evicted = Vec::new();
        for (used, key, size) in packs {
            if left <= self.limits.packs && bytes <= self.limits.bytes {
                break;
            }
            if is_spared(used, now, self.limits.spared) || !goes(&key)? {
                continue;
            }
            left -= 1;
            bytes -= size;
            evicted.push(Evicted { key, bytes: size });
        }
        Ok(evicted)
    }

    /// Remove an entry, first from sight: whoever finds its directory finds all of it. The caller
    /// holds the exclusive lock, whose file stays for those who wait for it.
    fn discard(&self, key: &str, why: &str) -> Result<()> {
        let trash = self.aside(key, why);
        match fs::rename(self.root.join(key), &trash) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(()) => remove(&trash),
        }
    }

    fn children(&self) -> Result<Vec<PathBuf>> {
        let entries = fs::read_dir(&self.root)?;
        let paths = entries.map(|entry| Ok(entry?.path()));
        paths
            .filter(|path| path.as_ref().map_or(true, |path: &PathBuf| path.is_dir()))
            .collect()
    }

    fn aside(&self, key: &str, why: &str) -> PathBuf {
        static NUMBER: AtomicU64 = AtomicU64::new(1);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        self.root
            .join(format!(".{why}-{key}-{}-{number}", process::id()))
    }

    fn lock_path(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.lock"))
    }

    /// Threads of one process take turns by this. `flock` does the same between processes.
    fn turn(&self, key: &str) -> Arc<Mutex<()>> {
        static TURNS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
        let mut turns = lock(TURNS.get_or_init(Mutex::default));
        Arc::clone(turns.entry(self.lock_path(key)).or_default())
    }

    /// The exclusive lock, unless anybody has any lock of this key.
    fn try_lock(&self, key: &str) -> Option<File> {
        let turn = self.turn(key);
        let _turn = turn.try_lock().ok()?;
        let file = self.open_lock(key).ok()?;
        file.try_lock().ok()?;
        Some(file)
    }

    /// Whether nobody has any lock of this key. Only those who use or make a pack make its lock.
    fn is_unused(&self, key: &str) -> bool {
        match File::open(self.lock_path(key)) {
            Ok(file) => file.try_lock().is_ok(),
            Err(error) => error.kind() == ErrorKind::NotFound,
        }
    }

    fn open_lock(&self, key: &str) -> io::Result<File> {
        let mut options = File::options();
        options.create(true).truncate(false).read(true).write(true);
        options.open(self.lock_path(key))
    }

    /// Take the lock of `key`, giving up with a specific error after polling for `limit`.
    fn lock_within(&self, key: &str, mode: LockMode, limit: Duration) -> Result<File> {
        let path = self.lock_path(key);
        let file = self.open_lock(key)?;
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
                    thread::sleep(LOCK_POLL_INTERVAL);
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(Error::PackCache(format!(
                        "timed out after {}s waiting for the {mode:?} lock {}",
                        limit.as_secs(),
                        path.display()
                    )));
                }
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum LockMode {
    Shared,
    Exclusive,
}

/// Whether an entry of this key would lie in the cache itself, and look like nothing else there.
fn names_a_pack(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with('.')
        && !key.ends_with(".lock")
        && !key.contains(['/', '\0'])
}

/// The key in a name that [`PackCache::aside`] gave. It may have hyphens itself.
fn key_aside(name: &str) -> Option<&str> {
    let prefixes = [".tmp-", ".corrupt-", ".evict-"];
    let rest = prefixes.iter().find_map(|p| name.strip_prefix(p))?;
    let (rest, number) = rest.rsplit_once('-')?;
    let (key, process) = rest.rsplit_once('-')?;
    let is_number = |part: &str| part.parse::<u64>().is_ok();
    (is_number(number) && is_number(process)).then_some(key)
}

/// The shared locks that this process holds until it ends.
fn leases() -> &'static Mutex<BTreeMap<PathBuf, File>> {
    static LEASES: OnceLock<Mutex<BTreeMap<PathBuf, File>>> = OnceLock::new();
    LEASES.get_or_init(Mutex::default)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // What these guard stays whole when a test that holds one panics.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Bounds the memory that cooks take together.
struct CookPermit(&'static (Mutex<usize>, Condvar));

impl CookPermit {
    fn acquire() -> Self {
        static COOKS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
        let (cooks, ended) = &COOKS;
        let full = |cooks: &mut usize| *cooks >= MAX_CONCURRENT_COOKS;
        let waited = ended.wait_while(lock(cooks), full);
        *waited.unwrap_or_else(|poisoned| poisoned.into_inner()) += 1;
        Self(&COOKS)
    }
}

impl Drop for CookPermit {
    fn drop(&mut self) {
        *lock(&self.0.0) -= 1;
        self.0.1.notify_one();
    }
}

/// Whether a directory has a whole pack: marked `.ready`, with a manifest that opens.
#[must_use]
pub fn is_ready_pack(directory: &Path) -> bool {
    directory.join(READY).is_file() && Cache::new(directory).open_current().is_ok()
}

fn is_spared(used: SystemTime, now: SystemTime, spared: Duration) -> bool {
    // A date in the future has no age: some clock is wrong, and the pack may well be new.
    now.duration_since(used).map_or(true, |age| age < spared)
}

fn size(path: &Path) -> u64 {
    let mut total = 0;
    let mut left = vec![path.to_owned()];
    while let Some(directory) = left.pop() {
        for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
            // One that cannot be read has been removed meanwhile.
            if let Ok(found) = entry.metadata() {
                if found.is_dir() {
                    left.push(entry.path());
                } else {
                    total += found.len();
                }
            }
        }
    }
    total
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
#[path = "pack_cache_tests.rs"]
mod tests;
