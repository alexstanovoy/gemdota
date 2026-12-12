use std::fs;
use std::io::Read;
use std::path::Path;

use heatel::{
    DirSource, Resource,
    vpk::{Entry, Vpk},
};

use crate::{Error, Result};

/// An ordered VPK mount. Resource reads are CRC-checked by heatel.
pub struct Install {
    source: DirSource,
    index: Vpk,
    overlays: Vec<Vpk>,
    shared: Option<(DirSource, Vpk)>,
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
        Ok(Self {
            source,
            index,
            overlays: Vec::new(),
            shared: None,
        })
    }

    /// Last mounted package takes priority. A map can reference its own resources
    /// as well as the base install, with the same precedence in every importer.
    pub fn overlay(mut self, archive: &str) -> Result<Self> {
        validate_path(archive)?;
        if self.overlays.len() >= 64 {
            return Err(Error::Limit("VPK mounts"));
        }
        let package = Vpk::open(&self.source, archive)?;
        package.verify_directory_md5()?;
        self.overlays.push(package);
        Ok(self)
    }

    /// All lookups prefer the game archive over shared engine assets. Include
    /// both directories in the installation fingerprint when using this mount.
    pub fn with_core(mut self, root: impl AsRef<Path>) -> Result<Self> {
        let source = DirSource::new(root.as_ref());
        let shared = Vpk::open(&source, "pak01_dir.vpk")?;
        shared.verify_directory_md5()?;
        self.shared = Some((source, shared));
        Ok(self)
    }

    pub fn shared(&self) -> Option<&Vpk> {
        self.shared.as_ref().map(|(_, vpk)| vpk)
    }

    pub(super) fn packages(&self) -> impl Iterator<Item = &Vpk> {
        self.overlays
            .iter()
            .rev()
            .chain(std::iter::once(&self.index))
    }

    pub fn world(&self, path: &str) -> Result<heatel::world::WorldDescriptors> {
        validate_path(path)?;
        Ok(heatel::world::WorldDescriptors::read(
            &self.source,
            &self.packages().collect::<Vec<_>>(),
            path,
        )?)
    }

    pub fn entities(&self, world: &str) -> Result<Vec<heatel::world::EntityLump>> {
        validate_path(world)?;
        Ok(heatel::world::active_entity_lumps(
            &self.source,
            &self.packages().collect::<Vec<_>>(),
            world,
        )?)
    }

    /// Entries of the main archive only. Use contains/read for layered lookup.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry<'_>> {
        self.index.entries()
    }

    /// Apply the same slash, case and compiled-extension normalization as
    /// resource imports before checking a script or event reference.
    pub fn contains_resource(&self, path: &str) -> bool {
        self.contains(&compiled(path))
    }

    pub fn contains(&self, path: &str) -> bool {
        self.byte_len(path).is_some()
    }

    /// Exact size of the original entry, including its preload bytes.
    pub fn byte_len(&self, path: &str) -> Option<u64> {
        validate_path(path).ok()?;
        self.packages()
            .chain(self.shared())
            .find_map(|vpk| vpk.get(path).map(|e| e.size()))
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        validate_path(path)?;
        for vpk in self.packages() {
            if let Some(entry) = vpk.get(path) {
                return Ok(vpk.read(&self.source, entry)?);
            }
        }
        if let Some((source, vpk)) = &self.shared {
            return Ok(vpk.read_file(source, path)?);
        }
        Err(heatel::Error::NotFound(path.to_owned()).into())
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
    if let Some(base) = path.strip_suffix("_c") {
        path.truncate(base.len());
    }
    // Legacy soundevent values name an input (.wav or .mp3). Both are
    // compiled to the same-stem VSND, irrespective of the stored codec.
    if let Some(base) = path
        .strip_suffix(".wav")
        .or_else(|| path.strip_suffix(".mp3"))
    {
        path.truncate(base.len());
        path.push_str(".vsnd");
    }
    path.push_str("_c");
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
