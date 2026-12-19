//! Add-on sound banks live in the shared VPK, but may name a loose sound
//! relative to their own game directory. Never search a different add-on.
use super::{
    Plan,
    install::{compiled, validate_path},
};
use crate::{Error, Result};
use gemdota2_assets::{Link, SourceSound};
use std::path::Path;
use std::{fs, io::ErrorKind};

impl Plan {
    /// Only for a file declared by this soundevent bank. The base game's
    /// VPK mount remains unchanged. Key the loose payload by content too.
    pub fn addon_sound(
        &mut self,
        addons: &Path,
        bank: &str,
        name: &str,
    ) -> Result<Option<Link<SourceSound>>> {
        let Some(addon) = bank
            .strip_prefix("soundevents/soundevents_")
            .and_then(|s| s.strip_suffix(".vsndevts_c"))
        else {
            return Ok(None);
        };
        if addon.is_empty()
            || !addon
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Ok(None);
        }
        let name = compiled(name);
        validate_path(&name)?;
        if !name.starts_with("sounds/") || !name.ends_with(".vsnd_c") {
            return Ok(None);
        }
        let mut file = addons.join(addon);
        if !file.join("addoninfo.txt").is_file() || file.is_symlink() {
            return Ok(None);
        }
        for segment in name.split('/') {
            file.push(segment);
            if file.is_symlink() {
                return Err(Error::Invalid("symbolic link in add-on sound path"));
            }
        }
        let metadata = match fs::metadata(&file) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if !metadata.is_file() || metadata.len() > 64 << 20 {
            return Err(Error::Limit("add-on sound"));
        }
        let mut bytes = vec![0; metadata.len() as usize];
        std::io::Read::read_exact(&mut fs::File::open(file)?, &mut bytes)?;
        heatel::sound::Sound::parse(&bytes, &mut heatel::Budget::new(128 << 20))?;
        self.addon_clip(&name, bank, bytes).map(Some)
    }
}
