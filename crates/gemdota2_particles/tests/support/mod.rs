use heatel::{DirSource, Resource, Vpk, particle::System};
use std::sync::OnceLock;

pub struct Install {
    pub source: DirSource,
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
        Ok(self.decode(name)?.system)
    }
    fn decode(&self, name: &str) -> heatel::Result<Decoded> {
        let bytes = self.package.read_file(&self.source, &format!("{name}_c"))?;
        let mut decoded = Decoded::read(&Resource::parse(&bytes)?)?;
        let system = &mut decoded.system;
        if let Some(path) = &system.snapshot_file
            && let Ok(bytes) = self.package.read_file(&self.source, &format!("{path}_c"))
        {
            system.snapshot = heatel::particle::Snapshot::read(&Resource::parse(&bytes)?).ok();
        }
        Ok(decoded)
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

use gemdota2_particles::bridge::{AssetId, AssetKind, Decoded, Resources};

impl Resources for Install {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        self.decode(path).map_err(|error| error.to_string())
    }

    fn sequence_frames(&self, path: &str) -> Option<Vec<u32>> {
        let bytes = self
            .package
            .read_file(&self.source, &format!("{path}_c"))
            .ok()?;
        let texture = heatel::Texture::parse(&bytes).ok()?;
        Some(
            texture
                .sheet()?
                .sequences
                .iter()
                .map(|s| s.frames.len() as u32)
                .collect(),
        )
    }

    fn model_sequences(&self, model: &str, names: &[String]) -> Option<Vec<u32>> {
        let bytes = self
            .package
            .read_file(&self.source, &format!("{model}_c"))
            .ok()?;
        let set = heatel::anim::AnimationSet::read(&Resource::parse(&bytes).ok()?).ok()?;
        names
            .iter()
            .map(|name| {
                set.sequences
                    .iter()
                    .position(|seq| seq.name.eq_ignore_ascii_case(name))
                    .map(|i| i as u32)
            })
            .collect()
    }

    fn resolve(&self, _: AssetKind, path: &str) -> Option<AssetId> {
        self.package
            .get(&format!("{path}_c"))
            .and_then(|entry| AssetId::new(entry.crc()))
    }
}
