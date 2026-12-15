//! Input fixtures only. Never write captures or cooked content into the checkout.
use heatel::{DirSource, Vpk};
use std::path::PathBuf;

/// Resolve the installed Dota `game/dota` directory from `DOTA_DIR` or `DOTAOSS_DOTA_PATH`.
#[must_use]
pub fn resolve_dota_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DOTA_DIR") {
        return PathBuf::from(dir);
    }
    let root = PathBuf::from(
        std::env::var_os("DOTAOSS_DOTA_PATH")
            .expect("set DOTA_DIR or DOTAOSS_DOTA_PATH to game/dota"),
    );
    let sub = root.join("game/dota");
    if sub.is_dir() { sub } else { root }
}

pub struct Install([(DirSource, Vpk); 2]);
impl Install {
    pub fn open() -> Self {
        let dota = resolve_dota_dir();
        Self([dota.clone(), dota.join("../core")].map(|path| {
            let source = DirSource::new(path);
            let archive = Vpk::open(&source, "pak01_dir.vpk").expect("mount installed package");
            (source, archive)
        }))
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        let (source, archive) = self
            .0
            .iter()
            .find(|(_, archive)| archive.get(path).is_some())
            .ok_or_else(|| format!("missing {path}"))?;
        archive
            .read_file(source, path)
            .map_err(|e| format!("{path}: {e}"))
    }
}
