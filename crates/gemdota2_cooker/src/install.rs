use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use heatel::{
    DirSource, Resource, Source,
    vpk::{Entry, Vpk},
};

use crate::{Error, Result};
pub(super) use gemdota2_assets::descriptor::{compiled_path as compiled, validate_path};

/// Base map, optional demo fallback, and up to 64 overlaid Panorama scene VPKs.
const MAX_VPK_MOUNTS: usize = 96;

/// An ordered VPK mount. Resource reads are CRC-checked by heatel.
pub struct Install {
    source: DirSource,
    index: Vpk,
    overlays: Vec<(Option<DirSource>, Vpk)>,
    loose_dirs: Vec<PathBuf>,
    fallbacks: Vec<(Option<DirSource>, Vpk)>,
    fallback_dirs: Vec<PathBuf>,
    shared: Option<(DirSource, Vpk)>,
}

enum Resolved<'a> {
    Vpk(&'a DirSource, &'a Vpk, Entry<'a>),
    Loose(PathBuf),
}

struct MountSource<'a>(&'a Install);

impl Source for MountSource<'_> {
    fn size(&self, path: &str) -> heatel::Result<u64> {
        for (src, _) in self.0.overlays.iter().rev() {
            if let Some(dir) = src
                && let Ok(len) = dir.size(path)
            {
                return Ok(len);
            }
        }
        if let Ok(len) = self.0.source.size(path) {
            return Ok(len);
        }
        for (src, _) in &self.0.fallbacks {
            if let Some(dir) = src
                && let Ok(len) = dir.size(path)
            {
                return Ok(len);
            }
        }
        self.0.source.size(path)
    }

    fn read_at(&self, path: &str, offset: u64, len: usize) -> heatel::Result<Vec<u8>> {
        for (src, _) in self.0.overlays.iter().rev() {
            if let Some(dir) = src
                && dir.size(path).is_ok()
            {
                return dir.read_at(path, offset, len);
            }
        }
        if self.0.source.size(path).is_ok() {
            return self.0.source.read_at(path, offset, len);
        }
        for (src, _) in &self.0.fallbacks {
            if let Some(dir) = src
                && dir.size(path).is_ok()
            {
                return dir.read_at(path, offset, len);
            }
        }
        self.0.source.read_at(path, offset, len)
    }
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
            loose_dirs: Vec::new(),
            fallbacks: Vec::new(),
            fallback_dirs: Vec::new(),
            shared: None,
        })
    }

    /// Last mounted package takes priority. A map can reference its own resources
    /// as well as the base install, with the same precedence in every importer.
    pub fn overlay(mut self, archive: &str) -> Result<Self> {
        self.push_overlay(archive)?;
        Ok(self)
    }

    /// Mount an overlay VPK in place without consuming `self`.
    pub fn push_overlay(&mut self, archive: &str) -> Result<()> {
        validate_path(archive)?;
        if self.overlays.len() + self.fallbacks.len() >= MAX_VPK_MOUNTS {
            return Err(Error::Limit("VPK mounts"));
        }
        let package = Vpk::open(&self.source, archive)?;
        package.verify_directory_md5()?;
        self.overlays.push((None, package));
        Ok(())
    }

    /// Mount a low-priority scene VPK searched only AFTER `overlays` and the main
    /// `pak01_dir.vpk` archive so scene-panel maps never shadow game/map assets.
    pub fn push_fallback_overlay(&mut self, archive: &str) -> Result<()> {
        validate_path(archive)?;
        if self.overlays.len() + self.fallbacks.len() >= MAX_VPK_MOUNTS {
            return Err(Error::Limit("VPK mounts"));
        }
        let package = Vpk::open(&self.source, archive)?;
        package.verify_directory_md5()?;
        self.fallbacks.push((None, package));
        Ok(())
    }

    /// Mount a low-priority fallback VPK from a sibling game directory (e.g. an addon map VPK
    /// embedded alongside a primary map so it never shadows primary map/base assets).
    pub fn push_fallback_overlay_at(
        &mut self,
        root: impl AsRef<Path>,
        archive: &str,
    ) -> Result<()> {
        validate_path(archive)?;
        if self.overlays.len() + self.fallbacks.len() >= MAX_VPK_MOUNTS {
            return Err(Error::Limit("VPK mounts"));
        }
        let dir = DirSource::new(root.as_ref());
        let package = Vpk::open(&dir, archive)?;
        package.verify_directory_md5()?;
        self.fallbacks.push((Some(dir), package));
        Ok(())
    }

    /// Mount an overlay VPK from a sibling game directory (e.g. an addon map VPK).
    pub fn overlay_at(mut self, root: impl AsRef<Path>, archive: &str) -> Result<Self> {
        validate_path(archive)?;
        if self.overlays.len() + self.fallbacks.len() >= MAX_VPK_MOUNTS {
            return Err(Error::Limit("VPK mounts"));
        }
        let dir = DirSource::new(root.as_ref());
        let package = Vpk::open(&dir, archive)?;
        package.verify_directory_md5()?;
        self.overlays.push((Some(dir), package));
        Ok(self)
    }

    /// Mount a loose asset directory (e.g. an addon root like `dota_addons/hero_demo`)
    /// searched after VPK overlays and before the base `pak01_dir.vpk` archive.
    pub fn overlay_dir(mut self, root: impl AsRef<Path>) -> Result<Self> {
        if self.loose_dirs.len() + self.fallback_dirs.len() >= 16 {
            return Err(Error::Limit("loose directory mounts"));
        }
        self.loose_dirs.push(root.as_ref().to_path_buf());
        Ok(self)
    }

    /// Mount a low-priority loose asset directory searched AFTER the base `pak01_dir.vpk`
    /// archive so embedded addon loose files never shadow base game textures.
    pub fn push_fallback_dir(&mut self, root: impl AsRef<Path>) -> Result<()> {
        if self.loose_dirs.len() + self.fallback_dirs.len() >= 16 {
            return Err(Error::Limit("loose directory mounts"));
        }
        self.fallback_dirs.push(root.as_ref().to_path_buf());
        Ok(())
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
            .map(|(_, vpk)| vpk)
            .chain(std::iter::once(&self.index))
            .chain(self.fallbacks.iter().map(|(_, vpk)| vpk))
    }

    pub fn world(&self, path: &str) -> Result<heatel::world::WorldDescriptors> {
        validate_path(path)?;
        let source = MountSource(self);
        Ok(heatel::world::WorldDescriptors::read(
            &source,
            &self.packages().collect::<Vec<_>>(),
            path,
        )?)
    }

    pub fn world_environment(&self, path: &str) -> Result<heatel_dota::world::DotaEnvironment> {
        validate_path(path)?;
        let source = MountSource(self);
        Ok(heatel_dota::world::DotaEnvironment::read(
            &source,
            &self.packages().collect::<Vec<_>>(),
            path,
        )?)
    }

    pub fn entities(&self, world: &str) -> Result<Vec<heatel::world::EntityLump>> {
        validate_path(world)?;
        let source = MountSource(self);
        Ok(heatel::world::active_entity_lumps(
            &source,
            &self.packages().collect::<Vec<_>>(),
            world,
        )?)
    }

    pub fn entities_with_keys(
        &self,
        world: &str,
        keys: &heatel::world::EntityKeyTable,
    ) -> Result<Vec<heatel::world::EntityLump>> {
        validate_path(world)?;
        let source = MountSource(self);
        Ok(heatel::world::active_entity_lumps_with_keys(
            &source,
            &self.packages().collect::<Vec<_>>(),
            world,
            keys,
        )?)
    }

    /// Entries of the main archive only. Use `all_entries` or `contains`/`read` for layered lookup.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry<'_>> {
        self.index.entries()
    }

    /// Deduplicated entries across every mounted VPK layer in precedence order
    /// (`overlays (newest first) -> main archive -> shared core archive`).
    pub fn all_entries(&self) -> Vec<Entry<'_>> {
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for vpk in self.packages().chain(self.shared()) {
            for entry in vpk.entries() {
                if seen.insert(entry.path()) {
                    out.push(entry);
                }
            }
        }
        out
    }

    /// Apply the same slash, case and compiled-extension normalization as
    /// resource imports before checking a script or event reference.
    pub fn contains_resource(&self, path: &str) -> bool {
        self.contains(&compiled(path))
    }

    pub fn contains(&self, path: &str) -> bool {
        self.byte_len(path).is_some()
    }

    fn resolve(&self, path: &str) -> Option<Resolved<'_>> {
        validate_path(path).ok()?;
        for (src, vpk) in self.overlays.iter().rev() {
            if let Some(entry) = vpk.get(path) {
                return Some(Resolved::Vpk(
                    src.as_ref().unwrap_or(&self.source),
                    vpk,
                    entry,
                ));
            }
        }
        for dir in self.loose_dirs.iter().rev() {
            let candidate = dir.join(path);
            if candidate.is_file() {
                return Some(Resolved::Loose(candidate));
            }
        }
        if let Some(entry) = self.index.get(path) {
            return Some(Resolved::Vpk(&self.source, &self.index, entry));
        }
        for (src, vpk) in &self.fallbacks {
            if let Some(entry) = vpk.get(path) {
                return Some(Resolved::Vpk(
                    src.as_ref().unwrap_or(&self.source),
                    vpk,
                    entry,
                ));
            }
        }
        for dir in &self.fallback_dirs {
            let candidate = dir.join(path);
            if candidate.is_file() {
                return Some(Resolved::Loose(candidate));
            }
        }
        self.shared
            .as_ref()
            .and_then(|(src, vpk)| vpk.get(path).map(|entry| Resolved::Vpk(src, vpk, entry)))
    }

    /// Return the on-disk path if `path` resolves from a mounted loose directory.
    pub fn loose_file(&self, path: &str) -> Option<PathBuf> {
        match self.resolve(path)? {
            Resolved::Loose(file) => Some(file),
            Resolved::Vpk(..) => None,
        }
    }

    /// Exact size of the original entry, including its preload bytes.
    pub fn byte_len(&self, path: &str) -> Option<u64> {
        match self.resolve(path)? {
            Resolved::Vpk(_, _, entry) => Some(entry.size()),
            Resolved::Loose(file) => fs::metadata(file)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len()),
        }
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        validate_path(path)?;
        match self.resolve(path) {
            Some(Resolved::Vpk(src, vpk, entry)) => Ok(vpk.read(src, entry)?),
            Some(Resolved::Loose(file)) => Ok(fs::read(file)?),
            None => Err(heatel::Error::NotFound(path.to_owned()).into()),
        }
    }

    /// Borrows the original block table and payload only for the duration of the import.
    pub fn resource<T>(
        &self,
        path: &str,
        import: impl FnOnce(&Resource<'_>) -> Result<T>,
    ) -> Result<T> {
        let compiled_path = compiled(path);
        let bytes = self.read(&compiled_path)?;
        let resource = Resource::parse(&bytes).map_err(|source| Error::Import {
            path: compiled_path.clone(),
            source: Box::new(source.into()),
        })?;
        import(&resource).map_err(|source| match source {
            Error::Import { .. } => source,
            other => Error::Import {
                path: compiled_path,
                source: Box::new(other),
            },
        })
    }
}

/// Fast cryptographic fingerprint over the mounted VPK directories, `steam.inf`,
/// and any extra loose files read by a scoped cook (verified directory MD5s cover
/// all archive entries without streaming multi-gigabyte VPK blobs).
pub fn mount_digest(files: &[(&str, &Path)]) -> Result<[u8; 32]> {
    let mut hash = blake3::Hasher::new_derive_key("gemdota2 mounted install v1");
    let mut buffer = vec![0; 1 << 20];
    for &(label, path) in files {
        let mut file = fs::File::open(path)?;
        let mut left = file.metadata()?.len();
        if left > 256 << 20 {
            return Err(Error::Limit("mount digest file"));
        }
        hash.update(label.as_bytes())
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
    Ok(*hash.finalize().as_bytes())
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
