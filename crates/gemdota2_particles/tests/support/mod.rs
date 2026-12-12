use heatel::{DirSource, Resource, Vpk, particle::System};
use std::sync::OnceLock;

pub struct Install {
    source: DirSource,
    pub package: Vpk,
}

pub fn install() -> &'static Install {
    static INSTALL: OnceLock<Install> = OnceLock::new();
    INSTALL.get_or_init(|| {
        let source = DirSource::new(
            std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota for install scenarios"),
        );
        let package = Vpk::open(&source, "pak01_dir.vpk").expect("build 6997 package");
        Install { source, package }
    })
}

impl Install {
    pub fn read(&self, name: &str) -> heatel::Result<System> {
        let bytes = self.package.read_file(&self.source, &format!("{name}_c"))?;
        System::read(&Resource::parse(&bytes)?)
    }

    pub fn hero(&self, name: &str) -> String {
        let suffix = format!("/{name}.vpcf_c");
        let path = self
            .package
            .entries()
            .map(|entry| entry.path())
            .find(|path| path.starts_with("particles/units/heroes/") && path.ends_with(&suffix))
            .unwrap_or_else(|| panic!("missing hero system {name}"));
        path.trim_end_matches("_c").to_owned()
    }
}

use gemdota2_particles::bridge::{AssetId, AssetKind, Resources};

impl Resources for Install {
    fn system(&self, path: &str) -> Result<System, String> {
        self.read(path).map_err(|error| error.to_string())
    }

    fn resolve(&self, _: AssetKind, path: &str) -> Option<AssetId> {
        self.package
            .get(&format!("{path}_c"))
            .and_then(|entry| AssetId::new(entry.crc()))
    }
}
