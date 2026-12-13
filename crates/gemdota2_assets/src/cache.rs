//! Native disk cache for immutable content. The manifest is the publication
//! point. A failed store can only leave unreferenced, reusable shard files.
use crate::{
    Completion, Descriptor, Encoded, Epoch, Error, Identity, Pack, Request, Result,
    descriptor::MAX_DESCRIPTOR, pack::MAX_INDEX,
};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

/// `root` is a host-owned cache directory. No filenames come from a pack.
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn index_path(&self, identity: Identity) -> PathBuf {
        self.root
            .join(format!("{}.index", blake3::Hash::from(identity.digest())))
    }

    pub fn shard_path(&self, request: Request) -> PathBuf {
        self.root
            .join(format!("{}.shard", blake3::Hash::from(request.digest())))
    }

    pub fn descriptor_path(&self) -> PathBuf {
        self.root.join("pack.desc")
    }

    /// Atomically publish the verified pack descriptor after storing the pack.
    pub fn store_descriptor(&self, descriptor: &Descriptor) -> Result<()> {
        let bytes = descriptor.encode();
        Descriptor::decode(&bytes)?;
        fs::create_dir_all(&self.root)?;
        replace(&self.descriptor_path(), &bytes)
    }

    /// Open a pack directly from its verified `pack.desc` without manual hex hashes.
    pub fn open_descriptor(&self) -> Result<(Descriptor, Pack)> {
        let bytes = read(&self.descriptor_path(), MAX_DESCRIPTOR)?;
        let descriptor = Descriptor::decode(&bytes)?;
        let pack = self
            .open(descriptor.identity)?
            .ok_or(Error::Invalid("descriptor pack index missing"))?;
        if pack.graph() != descriptor.graph {
            return Err(Error::Stale);
        }
        Ok((descriptor, pack))
    }

    /// An index miss is distinct from a damaged index. Shards are checked on demand.
    pub fn open(&self, expected: Identity) -> Result<Option<Pack>> {
        match read(&self.index_path(expected), MAX_INDEX) {
            Ok(bytes) => Pack::open(&bytes, expected).map(Some),
            Err(Error::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Load off the engine thread. A bad shard never reaches the ready state.
    pub fn load(&self, pack: &Pack, request: Request) -> Result<Completion> {
        let bytes = read(&self.shard_path(request), request.byte_len())?;
        pack.decode(request, &bytes)
    }

    pub fn store(&self, expected: Identity, encoded: &Encoded) -> Result<Pack> {
        let pack = Pack::open(&encoded.index, expected)?;
        let requests = pack.requests(Epoch::new(0));
        if requests.len() != encoded.shards.len() {
            return Err(Error::Invalid("cache shard count"));
        }
        fs::create_dir_all(&self.root)?;
        for (request, bytes) in requests.zip(&encoded.shards) {
            pack.decode(request, bytes)?;
            replace(&self.shard_path(request), bytes)?;
        }
        replace(&self.index_path(expected), &encoded.index)?;
        Ok(pack)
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
        return Ok(());
    }
    Err(Error::Limit("concurrent cache stores"))
}
