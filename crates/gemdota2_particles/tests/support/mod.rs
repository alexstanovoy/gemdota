use heatel::{DirSource, Resource, Vpk, particle::System};
use std::sync::OnceLock;

pub struct Install {
    pub source: DirSource,
    pub package: Vpk,
    /// What the engine brings, for what the game's own package lacks.
    core: Option<(DirSource, Vpk)>,
}

pub fn install() -> &'static Install {
    static INSTALL: OnceLock<Install> = OnceLock::new();
    INSTALL.get_or_init(|| {
        let root = std::env::var_os("DOTA_DIR");
        let root = root.expect("set DOTA_DIR to game/dota for install scenarios");
        let core = DirSource::new(std::path::Path::new(&root).join("../core"));
        let source = DirSource::new(root);
        let package = Vpk::open(&source, "pak01_dir.vpk").expect("build 6997 package");
        let core = Vpk::open(&core, "pak01_dir.vpk").map(|package| (core, package));
        Install {
            source,
            package,
            core: core.ok(),
        }
    })
}

impl Install {
    pub fn read(&self, name: &str) -> heatel::Result<System> {
        Ok(self.decode(name)?.system)
    }
    fn file(&self, name: &str) -> heatel::Result<Vec<u8>> {
        let path = format!("{name}_c");
        match &self.core {
            Some((source, core)) if self.package.get(&path).is_none() => {
                core.read_file(source, &path)
            }
            _ => self.package.read_file(&self.source, &path),
        }
    }
    fn decode(&self, name: &str) -> heatel::Result<Decoded> {
        let bytes = self.file(name)?;
        let mut decoded = Decoded::read(&Resource::parse(&bytes)?)?;
        let system = &mut decoded.system;
        if let Some(path) = &system.snapshot_file
            && let Ok(bytes) = self.file(path)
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
        let bytes = self.file(path).ok()?;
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
        let bytes = self.file(model).ok()?;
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
        let path = format!("{path}_c");
        let of_engine = || self.core.as_ref()?.1.get(&path);
        let entry = self.package.get(&path).or_else(of_engine)?;
        AssetId::new(entry.crc())
    }
}
