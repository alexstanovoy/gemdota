//! Build-time fingerprint of everything that decides what a cook makes: the code of the cooker and
//! of the crates in this workspace and beside it that it builds on, the versions and features of all
//! others, and the compiler. Packs are cached under it (`src/cache.rs`), so what cannot change a pack must not
//! change it: comments, tests, and packages that the cooker does not build on.
mod sources;

use std::{env, error::Error, fs, path::Path, process::Command};

fn main() -> Result<(), Box<dyn Error>> {
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        return Ok(());
    }
    let mut hash = blake3::Hasher::new_derive_key("gemdota2 asset cooker v2");
    hash.update(&run(Command::new(env::var("RUSTC")?).arg("-V"))?);

    let target = env::var("TARGET")?;
    let metadata = run(Command::new(env::var("CARGO")?).args([
        "metadata",
        "--offline",
        "--format-version",
        "1",
        "--filter-platform",
        &target,
    ]))?;
    let metadata: serde_json::Value = serde_json::from_slice(&metadata)?;
    let workspace = metadata["workspace_root"].as_str().ok_or("no workspace")?;
    // Which versions, and which features for every crate here, the packages below are built with.
    println!("cargo:rerun-if-changed={workspace}/Cargo.lock");
    println!("cargo:rerun-if-changed={workspace}/Cargo.toml");
    for package in sources::built_on(&metadata, env!("CARGO_PKG_NAME"))? {
        hash.update(package.identity.as_bytes()).update(&[0]);
        if let Some(root) = package.root {
            println!("cargo:rerun-if-changed={}/Cargo.toml", root.display());
            for part in sources::hash_package(&mut hash, &root)? {
                println!("cargo:rerun-if-changed={}", part.display());
            }
        }
    }
    let out = env::var("OUT_DIR")?;
    fs::write(Path::new(&out).join("identity"), hash.finalize().as_bytes())?;
    Ok(())
}

fn run(command: &mut Command) -> Result<Vec<u8>, Box<dyn Error>> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }
    Ok(output.stdout)
}
