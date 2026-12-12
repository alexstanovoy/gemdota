//! Input fixtures only. Never write captures or cooked content into the checkout.
use heatel::{DirSource, Vpk};
use std::path::PathBuf;

pub struct Install([(DirSource, Vpk); 2]);
impl Install {
    pub fn open() -> Self {
        let dota = PathBuf::from(
            std::env::var_os("DOTA_DIR")
                .expect("set DOTA_DIR to game/dota for build 6997 fixtures"),
        );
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
