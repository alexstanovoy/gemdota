//! Unified Pack v13 Content-Addressed Store (`store/`) serving BOTH native disk and static HTTP:
//! ```text
//! store/
//!   current.json          # ONLY mutable file (Cache-Control: no-cache)
//!   roots/<b3>.gd2m       # immutable manifest (Cache-Control: public, max-age=31536000, immutable)
//!   blobs/<b3>.gd2b       # immutable logical bundles (Cache-Control: public, max-age=31536000, immutable)
//! ```
use crate::{
    CLIENT_ABI, Completion, Compression, CurrentIndex, EncodedBundle, EncodedStore, Epoch, Error,
    Pack, Request, Result, Tier, format_hex32, pack::MAX_MANIFEST, parse_hex32,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const MAX_CURRENT_JSON: usize = 64 << 10;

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

    /// Verify one bundle against the manifest that names it, and write it.
    pub fn store_bundle(&self, pack: &Pack, bundle: &EncodedBundle) -> Result<()> {
        let mut requests = pack.requests(Epoch::new(0));
        let req = requests
            .nth(bundle.bucket.index())
            .ok_or(Error::Invalid("store bundle count"))?;
        if bundle.bundle_b3 != req.digest() || bundle.bytes.len() != req.byte_len() {
            return Err(Error::Invalid("store bundle digest or length"));
        }
        pack.decode(req, &bundle.bytes)?;
        replace(&self.blob_path(bundle.bundle_b3), &bundle.bytes)
    }

    /// Write the manifest once all of its bundles are there, and make it the current one.
    pub fn finish_store(&self, encoded: &EncodedStore) -> Result<()> {
        replace(&self.manifest_path(encoded.root_b3), &encoded.manifest)?;

        let mut current = self.read_current().unwrap_or_else(|_| CurrentIndex {
            abi: CLIENT_ABI,
            roots: BTreeMap::new(),
        });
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
    /// or `current.json`.
    pub fn gc(&self, keep_roots: &[[u8; 32]]) -> Result<GcStats> {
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
                // Never delete in-progress `.tmp` staging files from concurrent writers;
                // `replace()` cleans up its own staging file on error and renames on commit.
                if name.ends_with(".tmp") {
                    continue;
                }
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
        Ok(stats)
    }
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

/// Concurrent writers never share a staging file and readers see only complete files.
fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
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
        if let Some(parent) = path.parent()
            && let Ok(dir) = File::open(parent)
        {
            drop(dir.sync_all());
        }
        return Ok(());
    }
    Err(Error::Limit("concurrent cache stores"))
}
