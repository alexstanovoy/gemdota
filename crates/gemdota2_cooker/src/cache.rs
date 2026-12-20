//! Content-addressed cache key derivation for cooked asset packs.
//!
//! Combines `COOK_FINGERPRINT` (build-time BLAKE3 of cooker sources, dependency closure,
//! and toolchain), `dotaoss_core::BUILD_ID` (rules/registry/data identity), `PACK_VERSION`,
//! `DESCRIPTOR_VERSION`, canonicalized `CookOptions`, and `DOTA_DIR` source archive metadata
//! (`steam.inf` bytes + `pak01_dir.vpk` / `../core/pak01_dir.vpk` size and mtime — assuming a
//! standard Steam install where map VPKs update alongside `steam.inf`/`pak01_dir.vpk`) so cached
//! packs are reused across test runs and invalidated automatically on any cooker, rules, schema,
//! option, or Dota installation change.
use super::scoped::{CookOptions, HeroSelection, MapChoice};
use crate::{COOK_FINGERPRINT, Result};
use gemdota2_assets::{DESCRIPTOR_VERSION, PACK_VERSION, Tier};
use std::{collections::BTreeSet, fs, path::Path, time::UNIX_EPOCH};

const KEY_DOMAIN: &str = "gemdota2 pack cache key v1";

/// Compute the 32-byte BLAKE3 cache key for `options` under the current cooker fingerprint,
/// `dotaoss_core::BUILD_ID`, and pack/descriptor schema versions.
pub fn cook_cache_key(options: &CookOptions) -> Result<[u8; 32]> {
    cook_cache_key_with(
        options,
        PACK_VERSION,
        DESCRIPTOR_VERSION,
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
    pack_version: u16,
    descriptor_version: u16,
    cook_fingerprint: [u8; 32],
    rules_build_id: [u8; 32],
) -> Result<[u8; 32]> {
    let CookOptions {
        dota_dir,
        tier,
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
    } = options;

    let mut hasher = blake3::Hasher::new_derive_key(KEY_DOMAIN);
    hasher.update(&cook_fingerprint);
    hasher.update(&rules_build_id);
    hasher.update(&pack_version.to_le_bytes());
    hasher.update(&descriptor_version.to_le_bytes());

    let tier_tag: u8 = match tier {
        Tier::Bc => 1,
        Tier::Astc => 2,
        Tier::Etc2 => 3,
    };
    let map_tag: u8 = match map {
        MapChoice::Dota => 1,
        MapChoice::Demo => 2,
    };
    hasher.update(&[tier_tag, *skip_mips, map_tag]);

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

    hash_file_fingerprint(&mut hasher, &dota_dir.join("steam.inf"), true, false)?;
    hash_file_fingerprint(&mut hasher, &dota_dir.join("pak01_dir.vpk"), false, true)?;
    hash_file_fingerprint(
        &mut hasher,
        &dota_dir.join("../core/pak01_dir.vpk"),
        false,
        false,
    )?;

    Ok(*hasher.finalize().as_bytes())
}

fn hash_str_set<'a>(hasher: &mut blake3::Hasher, items: impl ExactSizeIterator<Item = &'a str>) {
    hasher.update(&(items.len() as u64).to_le_bytes());
    for item in items {
        hasher.update(&(item.len() as u64).to_le_bytes());
        hasher.update(item.as_bytes());
    }
}

fn hash_file_fingerprint(
    hasher: &mut blake3::Hasher,
    path: &Path,
    include_bytes: bool,
    required: bool,
) -> Result<()> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(err) if !required && err.kind() == std::io::ErrorKind::NotFound => {
            hasher.update(&[0]);
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    hasher.update(&[1]);
    hasher.update(&meta.len().to_le_bytes());
    let modified = meta.modified()?;
    let (neg, dur) = match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => (0u8, d),
        Err(err) => (1u8, err.duration()),
    };
    hasher.update(&[neg]);
    hasher.update(&dur.as_secs().to_le_bytes());
    hasher.update(&dur.subsec_nanos().to_le_bytes());
    if include_bytes {
        let bytes = fs::read(path)?;
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dota_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gemdota2_cooker_cache_key_test_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dota dir");
        fs::write(dir.join("steam.inf"), b"ClientVersion=7029\n").expect("write steam.inf");
        fs::write(dir.join("pak01_dir.vpk"), b"synthetic-vpk-header").expect("write pak01_dir.vpk");
        dir
    }

    #[test]
    fn cook_cache_key_is_deterministic_and_invalidates_on_any_input_change() {
        let dir = temp_dota_dir();
        let base_opts = CookOptions::for_map(
            dir.clone(),
            MapChoice::Dota,
            HeroSelection::List(vec!["hero_a".into(), "hero_b".into()]),
        );
        let fp = [0x11_u8; 32];
        let rules_id = dotaoss_core::BUILD_ID;
        let base = cook_cache_key_with(&base_opts, 8, 3, fp, rules_id).expect("base key");
        let repeat = cook_cache_key_with(&base_opts, 8, 3, fp, rules_id).expect("repeat key");
        assert_eq!(base, repeat, "identical options must hash identically");
        assert_eq!(
            cook_cache_key(&base_opts).expect("default key"),
            cook_cache_key_with(
                &base_opts,
                PACK_VERSION,
                DESCRIPTOR_VERSION,
                COOK_FINGERPRINT,
                dotaoss_core::BUILD_ID,
            )
            .expect("explicit default key"),
            "cook_cache_key must hash dotaoss_core::BUILD_ID"
        );

        // Hero list order and duplicates are canonicalized.
        let mut reordered = base_opts.clone();
        reordered.heroes =
            HeroSelection::List(vec!["hero_b".into(), "hero_a".into(), "hero_a".into()]);
        assert_eq!(
            cook_cache_key_with(&reordered, 8, 3, fp, rules_id).expect("reordered key"),
            base,
            "canonicalized hero list must produce identical key"
        );

        // Cooker fingerprint, rules BUILD_ID, pack version, and descriptor version must invalidate.
        assert_ne!(
            cook_cache_key_with(&base_opts, 8, 3, [0x22_u8; 32], rules_id).expect("fp change"),
            base
        );
        let mut alt_rules = rules_id;
        alt_rules[0] ^= 0x55;
        assert_ne!(
            cook_cache_key_with(&base_opts, 8, 3, fp, alt_rules).expect("rules BUILD_ID change"),
            base,
            "changing dotaoss_core::BUILD_ID must invalidate the pack cache key"
        );
        assert_ne!(
            cook_cache_key_with(&base_opts, 9, 3, fp, rules_id).expect("pack version change"),
            base
        );
        assert_ne!(
            cook_cache_key_with(&base_opts, 8, 4, fp, rules_id).expect("descriptor version change"),
            base
        );

        // Every CookOptions field must invalidate.
        let mut tier = base_opts.clone();
        tier.tier = Tier::Astc;
        assert_ne!(
            cook_cache_key_with(&tier, 8, 3, fp, rules_id).unwrap(),
            base
        );

        let mut mips = base_opts.clone();
        mips.skip_mips = 1;
        assert_ne!(
            cook_cache_key_with(&mips, 8, 3, fp, rules_id).unwrap(),
            base
        );

        let mut map = base_opts.clone();
        map.map = MapChoice::Demo;
        assert_ne!(cook_cache_key_with(&map, 8, 3, fp, rules_id).unwrap(), base);

        let mut heroes_all = base_opts.clone();
        heroes_all.heroes = HeroSelection::All;
        assert_ne!(
            cook_cache_key_with(&heroes_all, 8, 3, fp, rules_id).unwrap(),
            base
        );

        let mut tpl = base_opts.clone();
        tpl.extra_templates.insert("unit_a".into());
        assert_ne!(cook_cache_key_with(&tpl, 8, 3, fp, rules_id).unwrap(), base);

        let mut abil = base_opts.clone();
        abil.extra_abilities.insert("ability_a".into());
        assert_ne!(
            cook_cache_key_with(&abil, 8, 3, fp, rules_id).unwrap(),
            base
        );

        let mut item = base_opts.clone();
        item.extra_items.insert("item_a".into());
        assert_ne!(
            cook_cache_key_with(&item, 8, 3, fp, rules_id).unwrap(),
            base
        );

        for mutate in [
            (|o: &mut CookOptions| o.include_all_units = !o.include_all_units)
                as fn(&mut CookOptions),
            |o| o.include_world = !o.include_world,
            |o| o.include_hud = !o.include_hud,
            |o| o.include_particles = !o.include_particles,
            |o| o.include_audio = !o.include_audio,
        ] {
            let mut changed = base_opts.clone();
            mutate(&mut changed);
            assert_ne!(
                cook_cache_key_with(&changed, 8, 3, fp, rules_id).unwrap(),
                base
            );
        }

        // Source steam.inf and pak01_dir.vpk changes must invalidate.
        fs::write(dir.join("steam.inf"), b"ClientVersion=7030\n").expect("update steam.inf");
        let after_inf =
            cook_cache_key_with(&base_opts, 8, 3, fp, rules_id).expect("after steam.inf");
        assert_ne!(after_inf, base);

        fs::write(dir.join("pak01_dir.vpk"), b"synthetic-vpk-header-updated")
            .expect("update pak01_dir.vpk");
        let after_vpk = cook_cache_key_with(&base_opts, 8, 3, fp, rules_id).expect("after vpk");
        assert_ne!(after_vpk, after_inf);

        if let Err(err) = fs::remove_dir_all(&dir) {
            panic!("cleanup {}: {err}", dir.display());
        }
    }
}
