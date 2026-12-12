//! Write a transient fixture to a new, private probe directory. Never put
//! these files in a distributable bundle.
use heatel::{DirSource, Vpk};
use std::{env, fs, io::Write, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = PathBuf::from(
        env::args_os()
            .nth(1)
            .ok_or("provide a new fixture directory")?,
    );
    fs::create_dir(&directory)?;
    let source = DirSource::new(env::var_os("DOTA_DIR").ok_or("set DOTA_DIR")?);
    let archive = Vpk::open(&source, "pak01_dir.vpk")?;
    for (name, path) in [
        ("tracks", "soundstacks/soundstacks_dota_music.vsndstck_c"),
        (
            "events",
            "soundevents/music/valve_dota_001/soundevents_music.vsndevts_c",
        ),
        ("music", "sounds/music/valve_dota_001/music/killed.vsnd_c"),
        ("mix", "scripts/soundmixers.txt"),
        ("graph", "sounds/graphs/__main__.vmix_c"),
    ] {
        fs::write(directory.join(name), archive.read_file(&source, path)?)?;
    }
    let mut voices: Vec<_> = archive
        .entries()
        .map(|e| (e.size(), e.path()))
        .filter(|(_, p)| p.starts_with("sounds/vo/axe/") && p.ends_with(".vsnd_c"))
        .collect();
    voices.sort();
    if voices.len() < 32 {
        return Err("missing voice repertoire".into());
    }
    let mut output = fs::File::create_new(directory.join("lines"))?;
    for n in 0..32 {
        let data = archive.read_file(&source, &voices[(2 * n + 1) * voices.len() / 64].1)?;
        output.write_all(&u32::try_from(data.len())?.to_le_bytes())?;
        output.write_all(&data)?;
    }
    Ok(())
}
