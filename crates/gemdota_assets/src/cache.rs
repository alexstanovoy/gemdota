//! Unified Pack v13 Content-Addressed Store (`store/`) serving BOTH native disk and static HTTP:
//! ```text
//! store/
//!   current.json          # mutable: the roots in use (Cache-Control: no-cache)
//!   encoder.txt           # mutable: what encoded them, for the next cook alone (never immutable)
//!   .store.lock           # lock between cooks and `gc`, for them alone (never immutable)
//!   roots/<b3>.gd2m       # immutable manifest (Cache-Control: public, max-age=31536000, immutable)
//!   blobs/<b3>.gd2b       # immutable logical bundles (Cache-Control: public, max-age=31536000, immutable)
//! ```
use crate::{
    CLIENT_ABI, Codec, Completion, Compression, CurrentIndex, EncodedBundle, EncodedStore, Epoch,
    Error, Pack, Request, Result, Tier, format_hex32, pack::MAX_MANIFEST, parse_hex32,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions, TryLockError},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const MAX_CURRENT_JSON: usize = 64 << 10;
/// There is one root for each tier, and each takes a line of about 110 bytes.
const MAX_ENCODER_TXT: usize = 4 << 10;

/// Shared lock held while bundles are streamed into `blobs/` before the manifest is published.
/// Prevents [`Cache::gc`] from removing in-flight blobs and releases automatically on drop or
/// process exit.
pub struct WriteLease {
    _lock: File,
}

/// Garbage-collection summary returned by [`Cache::gc`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcStats {
    pub kept_roots: usize,
    pub removed_roots: usize,
    pub kept_blobs: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
}

/// Host-owned Pack v13 CAS store directory (`current.json`, `roots/`, `blobs/`).
/// Zero filenames are ever derived from untrusted pack strings (strictly hex BLAKE3).
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn current_path(&self) -> PathBuf {
        self.root.join("current.json")
    }

    #[must_use]
    pub fn encoder_path(&self) -> PathBuf {
        self.root.join("encoder.txt")
    }

    /// Acquire a shared write lease on `store/.store.lock` so [`Self::gc`] will not sweep
    /// newly streamed bundles before the manifest is published.
    pub fn write_lease(&self) -> Result<WriteLease> {
        fs::create_dir_all(&self.root)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(".store.lock"))?;
        file.lock_shared()?;
        Ok(WriteLease { _lock: file })
    }

    /// Read the recorded root-to-encoder-stamp map from `store/encoder.txt`, if present.
    pub fn read_encoders(&self) -> Result<BTreeMap<[u8; 32], String>> {
        let bytes = match read(&self.encoder_path(), MAX_ENCODER_TXT) {
            Ok(bytes) => bytes,
            Err(Error::Io(err)) if err.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(err) => return Err(err),
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Invalid("encoder.txt UTF-8"))?;
        let mut stamps = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((hex, stamp)) = line.split_once(' ') else {
                return Err(Error::Invalid("encoder.txt entry"));
            };
            let root = parse_hex32(hex)?;
            let stamp = stamp.trim();
            if stamp.is_empty() || stamp.chars().any(char::is_control) {
                return Err(Error::Invalid("encoder stamp"));
            }
            stamps.insert(root, stamp.to_owned());
        }
        Ok(stamps)
    }

    #[must_use]
    pub fn manifest_path(&self, root_b3: [u8; 32]) -> PathBuf {
        self.root
            .join("roots")
            .join(format!("{}.gd2m", format_hex32(&root_b3)))
    }

    #[must_use]
    pub fn blob_path(&self, bundle_b3: [u8; 32]) -> PathBuf {
        self.root
            .join("blobs")
            .join(format!("{}.gd2b", format_hex32(&bundle_b3)))
    }

    #[must_use]
    pub fn bundle_path(&self, request: Request) -> PathBuf {
        self.blob_path(request.digest())
    }

    /// Read and validate `store/current.json`.
    pub fn read_current(&self) -> Result<CurrentIndex> {
        let bytes = read(&self.current_path(), MAX_CURRENT_JSON)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Invalid("current.json UTF-8"))?;
        CurrentIndex::from_json(text)
    }

    /// Open a manifest directly by its 32-byte BLAKE3 root digest (`roots/<b3>.gd2m`).
    pub fn open_root(&self, root_b3: [u8; 32]) -> Result<Pack> {
        let bytes = read(&self.manifest_path(root_b3), MAX_MANIFEST)?;
        Pack::open_manifest(&bytes, Some(root_b3), None)
    }

    /// Open the active manifest for `tier` from `current.json`.
    pub fn open_tier(&self, tier: Tier) -> Result<Pack> {
        let current = self.read_current()?;
        let &root_b3 = current
            .roots
            .get(&tier)
            .ok_or(Error::Invalid("requested tier missing from current.json"))?;
        let pack = self.open_root(root_b3)?;
        if pack.identity().tier != tier {
            return Err(Error::Invalid("current.json tier mismatch"));
        }
        Ok(pack)
    }

    /// Open the best active pack from `current.json` matching the GPU adapter's
    /// supported texture compression (`Bc` -> `Astc` -> `Etc2`).
    pub fn open_for_compression(&self, compression: Compression) -> Result<Pack> {
        let current = self.read_current()?;
        let (tier, root_b3) = current.select_root(compression)?;
        let pack = self.open_root(root_b3)?;
        if pack.identity().tier != tier {
            return Err(Error::Invalid("current.json tier mismatch"));
        }
        Ok(pack)
    }

    /// Open the default active pack from `current.json` (prefers `Tier::Bc`, else first root).
    pub fn open_current(&self) -> Result<Pack> {
        let current = self.read_current()?;
        let (&tier, &root_b3) = current
            .roots
            .get_key_value(&Tier::Bc)
            .or_else(|| current.roots.iter().next())
            .ok_or(Error::Invalid("empty current.json roots"))?;
        let pack = self.open_root(root_b3)?;
        if pack.identity().tier != tier {
            return Err(Error::Invalid("current.json tier mismatch"));
        }
        Ok(pack)
    }

    /// Load and verify one logical bundle off the engine thread.
    pub fn load(&self, pack: &Pack, request: Request) -> Result<Completion> {
        let bytes = read(&self.bundle_path(request), request.byte_len())?;
        pack.decode(request, &bytes)
    }

    /// Atomically publish all `.gd2b` blobs, the `.gd2m` manifest, and `current.json`
    /// after verifying every bundle decodes cleanly.
    pub fn store_encoded(&self, encoded: &EncodedStore) -> Result<Pack> {
        let _lease = self.write_lease()?;
        let pack = self.begin_store(encoded)?;
        for bundle in &encoded.bundles {
            self.store_bundle(&pack, bundle)?;
        }
        self.finish_store(encoded)?;
        Ok(pack)
    }

    /// The first of three steps of [`Self::store_encoded`], for a caller that stores the bundles of
    /// a pack at once: open its manifest and make the directories.
    pub fn begin_store(&self, encoded: &EncodedStore) -> Result<Pack> {
        let pack = Pack::open_manifest(
            &encoded.manifest,
            Some(encoded.root_b3),
            Some(encoded.identity),
        )?;
        if pack.bucket_count() != encoded.bundles.len() {
            return Err(Error::Invalid("store bundle count"));
        }
        fs::create_dir_all(self.root.join("roots"))?;
        fs::create_dir_all(self.root.join("blobs"))?;
        Ok(pack)
    }

    /// Verify a finished bundle with the client's decoder and write it to `blobs/` before a
    /// manifest names it, then drop its in-memory payload bytes.
    ///
    /// Callers should hold a [`WriteLease`] from [`Self::write_lease`] until
    /// [`Self::finish_store_with_encoder`] publishes the manifest and syncs `blobs/`.
    pub fn store_ahead(&self, bundle: &mut EncodedBundle) -> Result<()> {
        if bundle.stored_len as usize != bundle.bytes.len() {
            return Err(Error::Invalid("store bundle length"));
        }
        if *blake3::hash(&bundle.bytes).as_bytes() != bundle.bundle_b3 {
            return Err(Error::Invalid("bundle digest"));
        }
        crate::pack::bundle::decode_bundle_wire(
            bundle.bucket.0,
            None,
            bundle.raw_len,
            bundle.raw_digest,
            &bundle.bytes,
        )?;
        fs::create_dir_all(self.root.join("blobs"))?;
        write(&self.blob_path(bundle.bundle_b3), &bundle.bytes)?;
        bundle.bytes = Vec::new();
        Ok(())
    }

    /// Verify one bundle against the manifest that names it, and write it.
    pub fn store_bundle(&self, pack: &Pack, bundle: &EncodedBundle) -> Result<()> {
        let mut requests = pack.requests(Epoch::new(0));
        let req = requests
            .nth(bundle.bucket.index())
            .ok_or(Error::Invalid("store bundle count"))?;
        if bundle.bundle_b3 != req.digest() || bundle.stored_len as usize != req.byte_len() {
            return Err(Error::Invalid("store bundle digest or length"));
        }
        if bundle.bytes.is_empty() {
            let stored = fs::symlink_metadata(self.blob_path(bundle.bundle_b3))?;
            return if stored.is_file() && stored.len() == req.byte_len() as u64 {
                Ok(())
            } else {
                Err(Error::Invalid("stored bundle length"))
            };
        }
        pack.decode(req, &bundle.bytes)?;
        replace(&self.blob_path(bundle.bundle_b3), &bundle.bytes)
    }

    /// Write the manifest once all of its bundles are there, and make it the current one.
    pub fn finish_store(&self, encoded: &EncodedStore) -> Result<()> {
        self.finish_store_with_encoder(encoded, None)
    }

    /// Write the manifest once all of its bundles are there, make it current, and bind its
    /// `root_b3` to `encoder_stamp` in `encoder.txt` so incremental bundle reuse strictly refuses
    /// after any encoder change or unstamped publish.
    pub fn finish_store_with_encoder(
        &self,
        encoded: &EncodedStore,
        encoder_stamp: Option<&str>,
    ) -> Result<()> {
        if let Some(stamp) = encoder_stamp
            && (stamp.is_empty() || stamp.chars().any(char::is_control))
        {
            return Err(Error::Invalid("encoder stamp"));
        }
        let blobs_dir = self.root.join("blobs");
        if blobs_dir.is_dir() {
            File::open(&blobs_dir)?.sync_all()?;
        }
        replace(&self.manifest_path(encoded.root_b3), &encoded.manifest)?;

        let mut current = self.read_current().unwrap_or_else(|_| CurrentIndex {
            abi: CLIENT_ABI,
            roots: BTreeMap::new(),
        });

        // Update `encoder.txt` before flipping `current.json`, retaining stamps for existing
        // live roots so an interrupted publish never mismatches an older root with a newer stamp.
        let mut live_roots: BTreeSet<[u8; 32]> = current.roots.values().copied().collect();
        live_roots.insert(encoded.root_b3);
        let mut stamps = self.read_encoders().unwrap_or_default();
        stamps.retain(|root, _| live_roots.contains(root));
        match encoder_stamp {
            Some(stamp) => {
                stamps.insert(encoded.root_b3, stamp.to_owned());
            }
            None => {
                stamps.remove(&encoded.root_b3);
            }
        }
        write_encoders(&self.encoder_path(), &stamps)?;

        current.abi = CLIENT_ABI;
        current.roots.insert(encoded.identity.tier, encoded.root_b3);
        replace(&self.current_path(), current.to_json().as_bytes())
    }

    /// Cryptographically verify a root manifest AND every bundle it references on disk.
    pub fn verify_root(&self, root_b3: [u8; 32]) -> Result<Pack> {
        let pack = self.open_root(root_b3)?;
        for req in pack.requests(Epoch::new(0)) {
            let _ = self.load(&pack, req)?;
        }
        Ok(pack)
    }

    /// Remove unreferenced `roots/*.gd2m` and `blobs/*.gd2b` not reachable from `keep_roots`
    /// or `current.json`, and the staging files of killed cooks. Refuses to run while an active
    /// cook holds a [`WriteLease`].
    pub fn gc(&self, keep_roots: &[[u8; 32]]) -> Result<GcStats> {
        let _gc_lock = if self.root.is_dir() {
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(self.root.join(".store.lock"))?;
            match file.try_lock() {
                Ok(()) => Some(file),
                Err(TryLockError::WouldBlock) => {
                    return Err(Error::Invalid("cache busy with active store"));
                }
                Err(TryLockError::Error(err)) => return Err(err.into()),
            }
        } else {
            None
        };
        let mut live_roots: BTreeSet<[u8; 32]> = keep_roots.iter().copied().collect();
        if let Ok(current) = self.read_current() {
            live_roots.extend(current.roots.values().copied());
        }
        let mut live_blobs: BTreeSet<[u8; 32]> = BTreeSet::new();
        for &root in &live_roots {
            let pack = self.open_root(root)?;
            for bucket in pack.buckets() {
                live_blobs.insert(bucket.bundle_b3);
            }
        }
        let mut stats = GcStats::default();
        let sweep_dir = |dir: &Path,
                         ext: &str,
                         live: &BTreeSet<[u8; 32]>,
                         kept: &mut usize,
                         removed: &mut usize,
                         freed: &mut u64|
         -> Result<()> {
            if !dir.is_dir() {
                return Ok(());
            }
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Some(hex) = name.strip_suffix(ext) else {
                    continue;
                };
                if parse_hex32(hex).is_ok_and(|h| live.contains(&h)) {
                    *kept += 1;
                } else {
                    *freed += entry.metadata().map_or(0, |m| m.len());
                    fs::remove_file(&path)?;
                    *removed += 1;
                }
            }
            Ok(())
        };
        sweep_dir(
            &self.root.join("roots"),
            ".gd2m",
            &live_roots,
            &mut stats.kept_roots,
            &mut stats.removed_roots,
            &mut stats.freed_bytes,
        )?;
        sweep_dir(
            &self.root.join("blobs"),
            ".gd2b",
            &live_blobs,
            &mut stats.kept_blobs,
            &mut stats.removed_blobs,
            &mut stats.freed_bytes,
        )?;
        for directory in [
            &self.root,
            &self.root.join("roots"),
            &self.root.join("blobs"),
        ] {
            stats.freed_bytes += remove_staging(directory)?;
        }
        Ok(stats)
    }
}

/// Bundles of an earlier pack indexed by `raw_digest`. Unchanged buckets are reused instead of
/// recompressed whenever the previous store was published with the exact same encoder stamp.
pub struct Previous {
    cache: Cache,
    buckets: BTreeMap<[u8; 32], (Codec, [u8; 32], u32)>,
}

impl Previous {
    /// Open the active pack for `tier` in `cache` ONLY if `encoder.txt` binds that exact root to
    /// `expected_stamp`. Reuse is a shortcut and no more, so a store that is missing, damaged or of
    /// another schema has nothing to reuse: the cook that asks writes it anew.
    #[must_use]
    pub fn open_for_encoder(cache: Cache, tier: Tier, expected_stamp: &str) -> Option<Self> {
        let &root_b3 = cache.read_current().ok()?.roots.get(&tier)?;
        let stamps = cache.read_encoders().ok()?;
        if stamps.get(&root_b3).map(String::as_str) != Some(expected_stamp) {
            return None;
        }
        let pack = cache.open_root(root_b3).ok()?;
        if pack.identity().tier != tier {
            return None;
        }
        let buckets = pack
            .buckets()
            .iter()
            .map(|b| (b.raw_digest, (b.codec, b.bundle_b3, b.stored_len)))
            .collect();
        Some(Self { cache, buckets })
    }

    /// Return the stored bundle bytes matching `raw_digest` rewritten for `bucket`, verifying
    /// exact length and BLAKE3 wire digest first.
    #[must_use]
    pub fn bundle(&self, raw_digest: &[u8; 32], bucket: u16) -> Option<(Codec, Vec<u8>)> {
        let &(codec, digest, len) = self.buckets.get(raw_digest)?;
        let mut wire = read(&self.cache.blob_path(digest), len as usize).ok()?;
        if wire.len() != len as usize || *blake3::hash(&wire).as_bytes() != digest {
            return None;
        }
        wire.get_mut(14..16)?.copy_from_slice(&bucket.to_le_bytes());
        Some((codec, wire))
    }
}

fn write_encoders(path: &Path, stamps: &BTreeMap<[u8; 32], String>) -> Result<()> {
    if stamps.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        return Ok(());
    }
    let mut text = String::new();
    for (root, stamp) in stamps {
        text.push_str(&format_hex32(root));
        text.push(' ');
        text.push_str(stamp);
        text.push('\n');
    }
    replace(path, text.as_bytes())
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(Error::Limit("cache file type or size"));
    }
    let mut file = File::open(path)?;
    let mut bytes = vec![0; meta.len() as usize];
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(Error::Invalid("cache length changed"));
    }
    Ok(bytes)
}

/// Remove the staging files of [`write`] in `directory` and tell their size. Those of a writer at
/// work look the same, so only the holder of the exclusive lock may call this.
fn remove_staging(directory: &Path) -> Result<u64> {
    let mut freed = 0;
    if !directory.is_dir() {
        return Ok(freed);
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(is_staging) && entry.file_type()?.is_file() {
            freed += entry.metadata()?.len();
            fs::remove_file(entry.path())?;
        }
    }
    Ok(freed)
}

/// Whether [`write`] gives this name to a staging file: that of a file of the store, the process
/// and the attempt.
fn is_staging(name: &str) -> bool {
    let is_number = |part: &str| part.parse::<u32>().is_ok();
    let target = name.strip_suffix(".tmp").and_then(|name| {
        let (name, attempt) = name.rsplit_once('.')?;
        let (target, process) = name.rsplit_once('.')?;
        (is_number(process) && is_number(attempt)).then_some(target)
    });
    target.is_some_and(|target| {
        let hex = target
            .strip_suffix(".gd2m")
            .or_else(|| target.strip_suffix(".gd2b"));
        matches!(target, "current.json" | "encoder.txt")
            || hex.is_some_and(|hex| parse_hex32(hex).is_ok())
    })
}

/// Concurrent writers never share a staging file and readers see only complete files.
fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    write(path, bytes)?;
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        drop(dir.sync_all());
    }
    Ok(())
}

/// [`replace`] whose new name may still be lost in a crash, until the directory is synced.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    if read(path, bytes.len()).is_ok_and(|existing| existing == bytes) {
        return Ok(());
    }
    for attempt in 0..32 {
        let staging = path.with_added_extension(format!("{}.{}.tmp", std::process::id(), attempt));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = result.and_then(|()| fs::rename(&staging, path)) {
            if let Err(cleanup_err) = fs::remove_file(&staging)
                && cleanup_err.kind() != ErrorKind::NotFound
            {
                return Err(cleanup_err.into());
            }
            return Err(e.into());
        }
        return Ok(());
    }
    Err(Error::Limit("concurrent cache stores"))
}
