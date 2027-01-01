//! Content-addressed cache key and stable ABI key derivation for Pack v13 stores.
//!
//! Combines `COOK_FINGERPRINT` (build-time BLAKE3 of the code of the cooker and its dependency
//! closure, and of the toolchain), `dotaoss_core::BUILD_ID` (rules/registry/data identity),
//! `FORMAT_VERSION`, `SCHEMA_VERSION`, `SCHEMA_SHAPE`, canonicalized `CookOptions` (including
//! `codec`), and the content of the archive directories in `DOTA_DIR`, so cached stores are reused
//! across runs and invalidated automatically on any cooker, rules, schema, codec, option, or Dota
//! installation change. A file that is written again with the same content changes nothing.
use super::scoped::{CookOptions, HeroSelection, MapChoice};
use crate::{COOK_FINGERPRINT, Error, Result};
use gemdota_assets::{Codec, FORMAT_VERSION, SCHEMA_SHAPE, SCHEMA_VERSION, Tier};
use std::{collections::BTreeSet, fs, io::ErrorKind, path::Path};

const KEY_DOMAIN: &str = "gemdota pack cache key v14";
const ABI_DOMAIN: &str = "gemdota pack abi key v13";

/// Compute the stable 32-byte ABI digest for `gemdota_cooker abi` (`stand.py` cache keying).
#[must_use]
pub fn cook_abi_key() -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key(ABI_DOMAIN);
    hasher.update(&FORMAT_VERSION.to_le_bytes());
    hasher.update(&SCHEMA_VERSION.to_le_bytes());
    hasher.update(&SCHEMA_SHAPE);
    hasher.update(&COOK_FINGERPRINT);
    hasher.update(&dotaoss_core::BUILD_ID);
    *hasher.finalize().as_bytes()
}

/// Stable lowercase hex ABI key printed by `gemdota_cooker abi`.
#[must_use]
pub fn cook_abi_hex() -> String {
    format!(
        "f{}-s{}-{}",
        FORMAT_VERSION,
        SCHEMA_VERSION,
        &blake3::Hash::from(cook_abi_key()).to_hex()[..16]
    )
}

/// Compute the 32-byte BLAKE3 cache key for `options` under the current cooker fingerprint,
/// `dotaoss_core::BUILD_ID`, and Pack v13 ABI (`FORMAT_VERSION`, `SCHEMA_VERSION`, `SCHEMA_SHAPE`).
pub fn cook_cache_key(options: &CookOptions) -> Result<[u8; 32]> {
    cook_cache_key_with(
        options,
        FORMAT_VERSION,
        SCHEMA_VERSION,
        SCHEMA_SHAPE,
        COOK_FINGERPRINT,
        dotaoss_core::BUILD_ID,
    )
}

/// Compute the lowercase 64-character hex cache key for `options`.
pub fn cook_cache_key_hex(options: &CookOptions) -> Result<String> {
    let key = cook_cache_key(options)?;
    Ok(blake3::Hash::from(key).to_hex().to_string())
}

/// Compute the 32-byte BLAKE3 cache key using explicit version and fingerprint parameters
/// (exposed for deterministic invalidation tests).
pub fn cook_cache_key_with(
    options: &CookOptions,
    format_version: u16,
    schema_version: u32,
    schema_shape: [u8; 32],
    cook_fingerprint: [u8; 32],
    rules_build_id: [u8; 32],
) -> Result<[u8; 32]> {
    let CookOptions {
        dota_dir,
        tier,
        codec,
        zstd_level,
        skip_mips,
        map,
        heroes,
        extra_templates,
        extra_abilities,
        extra_items,
        include_all_units,
        include_world,
        include_demo_map,
        include_hud,
        include_particles,
        include_audio,
        stream_to_cache: _,
        reuse_cache: _,
    } = options;

    let mut hasher = blake3::Hasher::new_derive_key(KEY_DOMAIN);
    hasher.update(&cook_fingerprint);
    hasher.update(&rules_build_id);
    hasher.update(&format_version.to_le_bytes());
    hasher.update(&schema_version.to_le_bytes());
    hasher.update(&schema_shape);

    let tier_tag: u8 = match tier {
        Tier::Bc => 1,
        Tier::Astc => 2,
        Tier::Etc2 => 3,
    };
    let codec_tag: u8 = match codec {
        Codec::Raw => 0,
        Codec::Lz4 => 1,
        Codec::Zstd => 2,
    };
    let map_tag: u8 = match map {
        MapChoice::Dota => 1,
        MapChoice::Demo => 2,
    };
    hasher.update(&[tier_tag, codec_tag, *skip_mips, map_tag]);
    hasher.update(&zstd_level.to_le_bytes());

    match heroes {
        HeroSelection::All => {
            hasher.update(&[0]);
        }
        HeroSelection::List(list) => {
            hasher.update(&[1]);
            let canonical: BTreeSet<&str> = list.iter().map(String::as_str).collect();
            hash_str_set(&mut hasher, canonical.into_iter());
        }
    }
    hash_str_set(&mut hasher, extra_templates.iter().map(String::as_str));
    hash_str_set(&mut hasher, extra_abilities.iter().map(String::as_str));
    hash_str_set(&mut hasher, extra_items.iter().map(String::as_str));

    hasher.update(&[
        u8::from(*include_all_units),
        u8::from(*include_world),
        u8::from(*include_demo_map),
        u8::from(*include_hud),
        u8::from(*include_particles),
        u8::from(*include_audio),
    ]);

    // An archive directory has the checksum of every file in its archive.
    hash_file(&mut hasher, &dota_dir.join("pak01_dir.vpk"))?;
    for optional in ["steam.inf", "../core/pak01_dir.vpk"] {
        match hash_file(&mut hasher, &dota_dir.join(optional)) {
            Err(Error::Io(missing)) if missing.kind() == ErrorKind::NotFound => {
                hasher.update(&[0]);
            }
            other => other?,
        }
    }

    Ok(*hasher.finalize().as_bytes())
}

fn hash_str_set<'a>(hasher: &mut blake3::Hasher, items: impl ExactSizeIterator<Item = &'a str>) {
    hasher.update(&(items.len() as u64).to_le_bytes());
    for item in items {
        hasher.update(&(item.len() as u64).to_le_bytes());
        hasher.update(item.as_bytes());
    }
}

fn hash_file(hasher: &mut blake3::Hasher, path: &Path) -> Result<()> {
    let digest = blake3::hash(&fs::read(path)?);
    hasher.update(&[1]).update(digest.as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::DEFAULT_ZSTD_LEVEL;
    use gemdota_scratch::Scratch;
    use std::time::{Duration, UNIX_EPOCH};

    fn temp_dota_dir() -> Scratch {
        let dir = Scratch::new("cache_key");
        fs::write(dir.join("steam.inf"), b"ClientVersion=7029\n").expect("write steam.inf");
        fs::write(dir.join("pak01_dir.vpk"), b"synthetic-vpk-header").expect("write pak01_dir.vpk");
        dir
    }

    #[test]
    fn cook_cache_key_is_deterministic_and_invalidates_on_any_input_change() {
        let dir = temp_dota_dir();
        let base_opts = CookOptions::for_map(
            dir.path().to_owned(),
            MapChoice::Dota,
            HeroSelection::List(vec!["hero_a".into(), "hero_b".into()]),
        );
        let fp = [0x11_u8; 32];
        let shape = [0x33_u8; 32];
        let rules_id = dotaoss_core::BUILD_ID;
        let base = cook_cache_key_with(&base_opts, 13, 13, shape, fp, rules_id).expect("base key");
        let repeat =
            cook_cache_key_with(&base_opts, 13, 13, shape, fp, rules_id).expect("repeat key");
        assert_eq!(base, repeat, "identical options must hash identically");
        assert_eq!(
            cook_cache_key(&base_opts).expect("default key"),
            cook_cache_key_with(
                &base_opts,
                FORMAT_VERSION,
                SCHEMA_VERSION,
                SCHEMA_SHAPE,
                COOK_FINGERPRINT,
                dotaoss_core::BUILD_ID,
            )
            .expect("explicit default key"),
            "cook_cache_key must hash dotaoss_core::BUILD_ID and SCHEMA_SHAPE"
        );
        assert!(cook_abi_hex().starts_with(&format!("f{FORMAT_VERSION}-s{SCHEMA_VERSION}-")));

        let mut reordered = base_opts.clone();
        reordered.heroes =
            HeroSelection::List(vec!["hero_b".into(), "hero_a".into(), "hero_a".into()]);
        assert_eq!(
            cook_cache_key_with(&reordered, 13, 13, shape, fp, rules_id).expect("reordered key"),
            base
        );

        assert_ne!(
            cook_cache_key_with(&base_opts, 13, 13, shape, [0x22_u8; 32], rules_id).unwrap(),
            base
        );
        let mut alt_rules = rules_id;
        alt_rules[0] ^= 0x55;
        assert_ne!(
            cook_cache_key_with(&base_opts, 13, 13, shape, fp, alt_rules).unwrap(),
            base
        );
        assert_ne!(
            cook_cache_key_with(&base_opts, 14, 13, shape, fp, rules_id).unwrap(),
            base
        );
        assert_ne!(
            cook_cache_key_with(&base_opts, 13, 14, shape, fp, rules_id).unwrap(),
            base
        );
        let mut alt_shape = shape;
        alt_shape[0] ^= 1;
        assert_ne!(
            cook_cache_key_with(&base_opts, 13, 13, alt_shape, fp, rules_id).unwrap(),
            base
        );

        let mut alt_codec = base_opts.clone();
        alt_codec.codec = Codec::Lz4;
        assert_ne!(
            cook_cache_key_with(&alt_codec, 13, 13, shape, fp, rules_id).unwrap(),
            base
        );

        let mut alt_level = base_opts.clone();
        alt_level.zstd_level = DEFAULT_ZSTD_LEVEL + 1;
        assert_ne!(
            cook_cache_key_with(&alt_level, 13, 13, shape, fp, rules_id).unwrap(),
            base
        );

        let mut streamed = base_opts.clone();
        streamed.stream_to_cache = Some(dir.join("out"));
        streamed.reuse_cache = Some(dir.join("prev"));
        assert_eq!(
            cook_cache_key_with(&streamed, 13, 13, shape, fp, rules_id).unwrap(),
            base
        );

        let mut tier = base_opts.clone();
        tier.tier = Tier::Astc;
        assert_ne!(
            cook_cache_key_with(&tier, 13, 13, shape, fp, rules_id).unwrap(),
            base
        );

        let mut mips = base_opts.clone();
        mips.skip_mips = 1;
        assert_ne!(
            cook_cache_key_with(&mips, 13, 13, shape, fp, rules_id).unwrap(),
            base
        );

        let mut map = base_opts.clone();
        map.map = MapChoice::Demo;
        assert_ne!(
            cook_cache_key_with(&map, 13, 13, shape, fp, rules_id).unwrap(),
            base
        );

        let mut heroes_all = base_opts.clone();
        heroes_all.heroes = HeroSelection::All;
        assert_ne!(
            cook_cache_key_with(&heroes_all, 13, 13, shape, fp, rules_id).unwrap(),
            base
        );

        for mutate in [
            (|o: &mut CookOptions| {
                o.extra_templates.insert("unit_a".into());
            }) as fn(&mut CookOptions),
            |o| {
                o.extra_abilities.insert("ability_a".into());
            },
            |o| {
                o.extra_items.insert("item_a".into());
            },
            |o| o.include_all_units = !o.include_all_units,
            |o| o.include_world = !o.include_world,
            |o| o.include_hud = !o.include_hud,
            |o| o.include_particles = !o.include_particles,
            |o| o.include_audio = !o.include_audio,
        ] {
            let mut changed = base_opts.clone();
            mutate(&mut changed);
            assert_ne!(
                cook_cache_key_with(&changed, 13, 13, shape, fp, rules_id).unwrap(),
                base
            );
        }

        fs::write(dir.join("steam.inf"), b"ClientVersion=7030\n").expect("update steam.inf");
        let after_inf =
            cook_cache_key_with(&base_opts, 13, 13, shape, fp, rules_id).expect("after steam.inf");
        assert_ne!(after_inf, base);

        fs::write(dir.join("pak01_dir.vpk"), b"synthetic-vpk-header-updated")
            .expect("update pak01_dir.vpk");
        let after_vpk =
            cook_cache_key_with(&base_opts, 13, 13, shape, fp, rules_id).expect("after vpk");
        assert_ne!(after_vpk, after_inf);
    }

    #[test]
    fn game_files_written_again_with_the_same_content_keep_the_key() {
        let dir = temp_dota_dir();
        let everyone = HeroSelection::All;
        let options = CookOptions::for_map(dir.path().to_owned(), MapChoice::Dota, everyone);
        let before = cook_cache_key(&options).expect("key");
        for (days, name) in [(1, "steam.inf"), (2, "pak01_dir.vpk")] {
            let path = dir.join(name);
            fs::write(&path, fs::read(&path).expect("read it")).expect("write it again");
            let file = fs::File::options().append(true).open(&path);
            let date = UNIX_EPOCH + Duration::from_secs(days * 86_400);
            file.and_then(|file| file.set_modified(date))
                .expect("date it differently");
        }
        assert_eq!(cook_cache_key(&options).expect("key"), before);
    }
}
