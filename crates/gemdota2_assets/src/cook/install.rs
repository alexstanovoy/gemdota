use std::fs;
use std::io::Read;
use std::path::Path;

use heatel::{
    DirSource, Resource,
    vpk::{Entry, Vpk},
};

use crate::{Error, Result};

/// One VPK mount. Resource reads are CRC-checked by heatel.
pub struct Install {
    source: DirSource,
    index: Vpk,
}

impl Install {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        Self::mount(root, "pak01_dir.vpk")
    }

    /// Also accepts a map or a language-specific VPK relative to the install.
    pub fn mount(root: impl AsRef<Path>, archive: &str) -> Result<Self> {
        validate_path(archive)?;
        let source = DirSource::new(root.as_ref());
        let index = Vpk::open(&source, archive)?;
        index.verify_directory_md5()?;
        Ok(Self { source, index })
    }

    pub fn archive(&self) -> &str {
        self.index.dir_path()
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry<'_>> {
        self.index.entries()
    }

    pub fn contains(&self, path: &str) -> bool {
        validate_path(path).is_ok() && self.index.get(path).is_some()
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        validate_path(path)?;
        Ok(self.index.read_file(&self.source, path)?)
    }

    /// Borrows the original block table and payload only for the duration of the import.
    pub fn resource<T>(
        &self,
        path: &str,
        import: impl FnOnce(&Resource<'_>) -> Result<T>,
    ) -> Result<T> {
        let bytes = self.read(&compiled(path))?;
        import(&Resource::parse(&bytes)?)
    }
}

pub(super) fn compiled(path: &str) -> String {
    let mut path = path.replace('\\', "/").to_ascii_lowercase();
    if !path.ends_with("_c") {
        path.push_str("_c");
    }
    path
}

pub(super) fn validate_path(path: &str) -> Result<()> {
    if path.len() > 512
        || path
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':'))
        || path.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(Error::Invalid("relative asset path"));
    }
    Ok(())
}

/// Fingerprint an immutable game directory once, off the engine thread. Sorted
/// relative paths and length-delimited contents include loose files and every shard.
pub fn install_digest(root: &Path) -> Result<[u8; 32]> {
    let mut hash = blake3::Hasher::new_derive_key("gemdota2 install v1");
    let mut dirs = vec![root.to_owned()];
    let mut count = 0;
    let mut buffer = vec![0; 1 << 20];
    while let Some(dir) = dirs.pop() {
        let mut children = Vec::new();
        for item in fs::read_dir(dir)? {
            count += 1;
            if count > 1 << 20 {
                return Err(Error::Limit("install entries"));
            }
            children.push(item?);
        }
        children.sort_by_key(|item| item.file_name());
        for item in children {
            let path = item.path();
            let name = path
                .strip_prefix(root)
                .map_err(|_| Error::Invalid("install root"))?
                .to_str()
                .ok_or(Error::Invalid("install filename"))?
                .replace(std::path::MAIN_SEPARATOR, "/");
            validate_path(&name)?;
            let kind = item.file_type()?;
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            if !kind.is_file() {
                return Err(Error::Invalid("non-file in install"));
            }
            let mut file = fs::File::open(path)?;
            let mut left = file.metadata()?.len();
            hash.update(name.as_bytes())
                .update(&[0])
                .update(&left.to_le_bytes());
            while left > 0 {
                let len = left.min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..len])?;
                hash.update(&buffer[..len]);
                left -= len as u64;
            }
            if file.read(&mut buffer[..1])? != 0 {
                return Err(Error::Invalid("install changed while hashing"));
            }
        }
    }
    Ok(*hash.finalize().as_bytes())
}
