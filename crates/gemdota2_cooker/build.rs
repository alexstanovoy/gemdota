//! Build-time fingerprint covering the native cooker sources, direct path
//! dependencies (`gemdota2_anim`, `gemdota2_assets`, `gemdota2_audio`, `gemdota2_wire`, `heatel`,
//! `heatel_dota`, `dotaoss_core`, `dotaoss_proto`, `dotaoss_replay`), lockfile,
//! and rustc version.
use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

fn hash_file(hash: &mut blake3::Hasher, root: &Path, file: &Path) -> io::Result<()> {
    println!("cargo:rerun-if-changed={}", file.display());
    let name = file
        .strip_prefix(root)
        .unwrap()
        .to_str()
        .unwrap()
        .replace('\\', "/");
    hash.update(name.as_bytes())
        .update(&[0])
        .update(blake3::hash(&fs::read(file)?).as_bytes());
    Ok(())
}

fn hash_sources(hash: &mut blake3::Hasher, root: &Path) -> io::Result<()> {
    hash_file(hash, root, &root.join("Cargo.toml"))?;
    let mut dirs = vec![root.join("src")];
    while let Some(dir) = dirs.pop() {
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut files = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        files.sort_by_key(|file| file.file_name());
        for file in files {
            if file.file_type()?.is_dir() {
                dirs.push(file.path());
            } else {
                hash_file(hash, root, &file.path())?;
            }
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        return Ok(());
    }
    let mut hash = blake3::Hasher::new_derive_key("gemdota2 asset cooker v1");
    let version = Command::new(env::var_os("RUSTC").unwrap())
        .arg("-V")
        .output()?;
    assert!(version.status.success());
    hash.update(&version.stdout);
    // Resolve path dependencies through Cargo so the digest never depends on a checkout location.
    let metadata = Command::new(env::var_os("CARGO").unwrap())
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
        ])
        .output()?;
    assert!(
        metadata.status.success(),
        "{}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout)?;
    let workspace = Path::new(metadata["workspace_root"].as_str().unwrap());
    hash_file(&mut hash, workspace, &workspace.join("Cargo.lock"))?;
    hash_file(&mut hash, workspace, &workspace.join("Cargo.toml"))?;
    let manifest = env::current_dir()?;
    hash_file(&mut hash, &manifest, &manifest.join("build.rs"))?;
    hash_sources(&mut hash, &manifest)?;
    let package = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == env!("CARGO_PKG_NAME"))
        .unwrap();
    for dependency in package["dependencies"].as_array().unwrap() {
        if dependency["kind"].is_null()
            && let Some(root) = dependency["path"].as_str()
        {
            hash_sources(&mut hash, Path::new(root))?;
        }
    }
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("identity"),
        hash.finalize().as_bytes(),
    )
}
