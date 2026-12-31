//! Immutable install inputs are shared. Each scenario owns its engine state.
mod appearance;
mod audio;
mod authored;
mod cache;
mod deformations;
mod effects;
mod fingerprint;
mod geometry;
mod loadouts;
mod material;
mod parallel;
mod templates;
mod textures;

use gemdota_cooker::{Catalog, Cosmetics, Install};
use std::{path::PathBuf, sync::OnceLock};

fn dota_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DOTA_DIR") {
        return PathBuf::from(dir);
    }
    let root = PathBuf::from(std::env::var_os("DOTAOSS_DOTA_PATH").expect("set DOTA_DIR"));
    let sub = root.join("game/dota");
    if sub.is_dir() { sub } else { root }
}

fn install() -> &'static Install {
    static DATA: OnceLock<Install> = OnceLock::new();
    DATA.get_or_init(|| Install::open(dota_dir()).unwrap())
}

fn catalog() -> &'static Catalog {
    static DATA: OnceLock<Catalog> = OnceLock::new();
    DATA.get_or_init(|| Catalog::read(install()).unwrap())
}

fn cosmetics() -> &'static Cosmetics {
    static DATA: OnceLock<Cosmetics> = OnceLock::new();
    DATA.get_or_init(|| Cosmetics::read(install()).unwrap())
}

#[test]
fn build_7029_has_the_model_archive_and_embedded_blocks() {
    let install = install();
    let models = install.entries().filter(|entry| entry.ext() == "vmdl_c");
    assert_eq!(models.count(), 19_170);
    let bytes = install.read("models/heroes/axe/axe.vmdl_c").unwrap();
    let resource = heatel::Resource::parse(&bytes).unwrap();
    for kind in [b"DATA", b"CTRL", b"MDAT", b"ASEQ", b"ANIM"] {
        assert!(resource.block(kind).is_some(), "{kind:?}");
    }
    assert!(install.read("../steam.inf").is_err());
}
mod coverage;
mod pack_budgets;
mod roster_audit;
mod sound;
mod sound_audit;
mod sound_coverage;
mod world;
