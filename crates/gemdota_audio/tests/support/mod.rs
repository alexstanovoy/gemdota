use heatel::{DirSource, Vpk};
use std::path::PathBuf;

pub struct Install([(DirSource, Vpk); 2]);
impl Install {
    pub fn open() -> Self {
        let dota = PathBuf::from(
            std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota for install scenarios"),
        );
        Self([dota.clone(), dota.join("../core")].map(|path| {
            let src = DirSource::new(path);
            let pak = Vpk::open(&src, "pak01_dir.vpk").unwrap();
            (src, pak)
        }))
    }
    pub fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        let (src, pak) = self
            .0
            .iter()
            .find(|(_, pak)| pak.get(path).is_some())
            .ok_or_else(|| format!("missing {path}"))?;
        pak.read_file(src, path)
            .map_err(|err| format!("{path}: {err}"))
    }
}
