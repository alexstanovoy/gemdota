use dotaoss_proto::{AbilityId, UnitTemplateId};
use gemdota2_assets::{
    AssetState, Assets, Epoch, Pack, Tier,
    cook::{CookOptions, HeroSelection, MapChoice, Plan, cook_pack, model},
    texture::Class,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[test]
fn all_128_heroes_and_core_units_pass_catalog_models_wearables_portraits_and_icons() {
    let install = super::install();
    let catalog = super::catalog();
    let cosmetics = super::cosmetics();

    assert_eq!(dotaoss_core::HEROES.len(), 128);
    assert_eq!(catalog.iter().filter(|t| t.hero.is_some()).count(), 128);

    let mut plan = Plan::new(Tier::Bc, 0);
    let mut max_hero_bones = 0usize;
    let mut max_wearable_bones = 0usize;
    let mut total_wearables = 0usize;

    for hero_def in &dotaoss_core::HEROES {
        let key = hero_def.key;
        let tmpl = catalog
            .named(key)
            .unwrap_or_else(|| panic!("hero missing in catalog: {key}"));
        assert!(tmpl.hero_meta.is_some(), "missing HeroScriptMeta for {key}");
        assert!(
            tmpl.anim.attack.point_us.is_some(),
            "missing AttackAnimationPoint for {key}"
        );
        assert!(
            !tmpl.anim.casts.is_empty(),
            "missing cast AnimBindings for {key}"
        );

        let base_path = tmpl
            .model
            .as_deref()
            .unwrap_or_else(|| panic!("missing base Model for {key}"));
        let base_model = model(install, base_path, Class::Hero)
            .unwrap_or_else(|e| panic!("failed to cook base model {base_path} for {key}: {e:?}"));
        assert!(!base_model.bones.is_empty(), "empty skeleton for {key}");
        assert!(
            base_model.bones.len() <= 512,
            "hero {key} exceeds 512-bone GPU limit: {}",
            base_model.bones.len()
        );
        max_hero_bones = max_hero_bones.max(base_model.bones.len());

        let comp = format!("{base_path}_c");
        let bytes = install
            .read(&comp)
            .unwrap_or_else(|e| panic!("missing compiled model {comp}: {e:?}"));
        let res = heatel::Resource::parse(&bytes).expect("parse hero vmdl_c");
        assert!(
            res.block(b"ASEQ").is_some() || res.block(b"ANIM").is_some(),
            "hero {key} ({base_path}) missing ASEQ/ANIM animation blocks"
        );

        let appearance = cosmetics
            .assemble(install, tmpl, &[], &mut plan)
            .unwrap_or_else(|e| panic!("cosmetics.assemble failed for {key}: {e:?}"));
        let portrait = appearance
            .portrait
            .as_ref()
            .unwrap_or_else(|| panic!("missing Portrait framing for {key} ({base_path})"));
        assert!(
            !portrait.activity.is_empty(),
            "empty Portrait activity for {key}"
        );
        assert!(
            portrait.fov.is_finite() && portrait.fov > 0.0 && portrait.far > 1.0,
            "invalid Portrait camera for {key}: fov={} far={}",
            portrait.fov,
            portrait.far
        );

        for eq in &appearance.equipment {
            for part in eq.wearable.iter().chain(&eq.additional) {
                total_wearables += 1;
                max_wearable_bones = max_wearable_bones.max(part.bone_merge.len());
                assert!(
                    part.bone_merge.len() <= 512,
                    "wearable {} on {key} exceeds 512 bones",
                    eq.slot
                );
                for target in part.bone_merge.iter().flatten() {
                    assert!(
                        usize::from(*target) < base_model.bones.len(),
                        "wearable {} on {key} references out-of-range bone {target} >= {}",
                        eq.slot,
                        base_model.bones.len()
                    );
                }
            }
        }

        for path in [
            format!("panorama/images/heroes/{key}_png.vtex_c"),
            format!("panorama/images/heroes/selection/{key}_png.vtex_c"),
            format!("panorama/images/heroes/icons/{key}_png.vtex_c"),
        ] {
            assert!(
                install.contains(&path),
                "missing hero HUD icon {path} for {key}"
            );
        }
    }

    assert!(
        max_hero_bones == 270,
        "expected Dota 7029 max hero bone count == 270 (Bex), got {max_hero_bones}"
    );
    assert!(
        total_wearables >= 580,
        "expected >= 580 default wearables across 128 heroes, got {total_wearables}"
    );
    assert!(
        max_wearable_bones <= 256,
        "unexpected wearable bone count {max_wearable_bones}"
    );

    // Core map entities (`UnitTemplateId` excluding the two map-entity fountain triggers).
    let mut core_units_checked = 0usize;
    let mut max_unit_bones = 0usize;
    for tid in UnitTemplateId::all() {
        if tid.is_retired() {
            continue;
        }
        let Some(k) = tid.key() else { continue };
        let Some(tmpl) = catalog.named(k) else {
            assert!(
                k.starts_with("ent_dota_fountain_"),
                "unexpected non-fountain UnitTemplateId missing in catalog: {k}"
            );
            continue;
        };
        let mpath = tmpl
            .model
            .as_deref()
            .unwrap_or_else(|| panic!("core unit {k} missing Model"));
        assert!(
            install.contains_resource(mpath),
            "core unit {k} model {mpath} missing from VPK"
        );
        let cooked = model(install, mpath, Class::World)
            .unwrap_or_else(|e| panic!("core unit {k} model {mpath} cook error: {e:?}"));
        assert!(
            cooked.bones.len() <= 512,
            "core unit {k} exceeds 512 bones: {}",
            cooked.bones.len()
        );
        max_unit_bones = max_unit_bones.max(cooked.bones.len());
        core_units_checked += 1;
    }
    assert!(
        core_units_checked >= 320,
        "expected >= 320 core unit templates verified, got {core_units_checked}"
    );
    println!(
        "128-hero & core unit audit OK: 128 heroes, {total_wearables} wearables (max_hero_bones={max_hero_bones}, max_wearable_bones={max_wearable_bones}), {core_units_checked} core unit templates (max_unit_bones={max_unit_bones})"
    );
}

fn resolve_dota_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DOTA_DIR") {
        return PathBuf::from(dir);
    }
    let root = PathBuf::from(std::env::var_os("DOTAOSS_DOTA_PATH").expect("DOTA_DIR"));
    let sub = root.join("game/dota");
    if sub.is_dir() { sub } else { root }
}

#[test]
fn cook_pack_all_128_heroes_covers_icons_particles_and_sound_bank() {
    let dota_dir = resolve_dota_dir();
    let mut opts = CookOptions::for_map(dota_dir, MapChoice::Dota, HeroSelection::All);
    opts.skip_mips = 2;
    opts.include_world = false;
    opts.include_all_units = true;
    opts.include_hud = true;
    opts.include_particles = true;
    opts.include_audio = true;

    let report = cook_pack(&opts).expect("cook_pack for all 128 heroes");
    assert_eq!(report.hero_count, 128, "expected 128 cooked heroes");
    assert!(
        report.unit_count >= 190,
        "expected >= 190 cooked non-hero unit templates, got {}",
        report.unit_count
    );
    assert_eq!(
        report.descriptor.hud_art.heroes.len(),
        128,
        "expected all 128 heroes in HudArt"
    );
    for h in &report.descriptor.hud_art.heroes {
        assert!(
            h.portrait.is_some() && h.selection_portrait.is_some() && h.minimap_icon.is_some(),
            "incomplete hero HUD icons for HeroId({})",
            h.hero_id
        );
    }

    // Verify ZERO missing icons across every slotted, innate, scepter, and shard ability of all 128 heroes!
    let icon_ids: BTreeSet<u16> = report
        .descriptor
        .hud_art
        .abilities
        .iter()
        .map(|a| a.id)
        .collect();
    let mut missing_hero_ability_icons = Vec::new();
    for hero_def in &dotaoss_core::HEROES {
        let mut kit = BTreeSet::new();
        for &ab in hero_def.abilities.iter().chain(&hero_def.innate) {
            kit.insert(ab);
        }
        if let Some(hdata) = dotaoss_core::hero_data(hero_def.id) {
            for &key in hdata.abilities.iter().chain(hdata.script_slots) {
                if key.is_empty() || key == "generic_hidden" || key.starts_with("special_bonus_") {
                    continue;
                }
                if let Some(ab_id) = AbilityId::from_key(key) {
                    kit.insert(ab_id);
                }
            }
        }
        for ab_id in kit {
            let Some(ab_def) = dotaoss_core::ability_def(ab_id) else {
                continue;
            };
            if ab_def.retired
                || (ab_def.hidden
                    && !ab_def.granted_by_scepter
                    && !ab_def.granted_by_shard
                    && !ab_def.innate)
            {
                continue;
            }
            if !icon_ids.contains(&ab_id.0) {
                missing_hero_ability_icons.push((hero_def.key, ab_def.key));
            }
        }
    }
    assert!(
        missing_hero_ability_icons.is_empty(),
        "missing cooked HUD icons for {} hero abilities: {:?}",
        missing_hero_ability_icons.len(),
        missing_hero_ability_icons
    );

    // Check per-hero particle binding coverage (including the 10 heroes with non-verbatim particle dirs!).
    let mut particles_by_ability: BTreeMap<&str, &str> = BTreeMap::new();
    for b in &report.descriptor.ability_particles {
        particles_by_ability.insert(b.ability.as_str(), b.path.as_str());
    }
    let mut heroes_with_particles = 0usize;
    let mut heroes_without_particles = Vec::new();
    for hero_def in &dotaoss_core::HEROES {
        let has_any = hero_def
            .abilities
            .iter()
            .filter_map(|&id| dotaoss_core::ability_def(id))
            .any(|ab| particles_by_ability.contains_key(ab.key));
        if has_any {
            heroes_with_particles += 1;
        } else {
            heroes_without_particles.push(hero_def.key);
        }
    }
    assert_eq!(
        heroes_with_particles, 128,
        "expected all 128/128 heroes with bound ability particles, got {heroes_with_particles}/128 (without: {heroes_without_particles:?})"
    );
    // Explicitly check heroes whose particle dirs differ from `hero_<short>` now resolve real particles.
    for expected_ab in [
        "drow_ranger_frost_arrows",
        "crystal_maiden_crystal_nova",
        "witch_doctor_paralyzing_cask",
        "sandking_burrowstrike",
        "storm_spirit_static_remnant",
        "vengefulspirit_magic_missile",
        "naga_siren_mirror_image",
        "abyssal_underlord_firestorm",
        "axe_berserkers_call",
        "invoker_sun_strike",
    ] {
        assert!(
            particles_by_ability.contains_key(expected_ab),
            "expected cooked ability particle for {expected_ab}"
        );
    }

    // Verify SoundBank decodes cleanly and binds hero cast, attack, and death triggers across the 128 roster!
    let pack = Pack::open(&report.cooked.bytes.index, report.cooked.identity).expect("open pack");
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let bank_link = report
        .descriptor
        .sound_bank
        .expect("cooked SoundBank must exist");
    let bank_key = pack.key(bank_link).expect("bank key");
    let req = pack.request(bank_key, assets.epoch()).expect("bank req");
    assets
        .publish(
            pack.decode(req, &report.cooked.bytes.shards[req.ordinal()])
                .expect("decode bank shard"),
        )
        .expect("publish bank shard");
    let AssetState::Ready(bank_blob) = assets.get(bank_key) else {
        panic!("SoundBank not ready");
    };
    let bank = gemdota2_audio::SoundBank::decode(&bank_blob.bytes).expect("decode SoundBank");
    let mut attack_heroes = 0usize;
    let mut death_heroes = 0usize;
    for hero_def in &dotaoss_core::HEROES {
        if bank
            .bindings
            .events(gemdota2_audio::Trigger::AttackLaunched, hero_def.key)
            .next()
            .is_some()
        {
            attack_heroes += 1;
        }
        if bank
            .bindings
            .events(gemdota2_audio::Trigger::Death, hero_def.key)
            .next()
            .is_some()
        {
            death_heroes += 1;
        }
    }
    assert!(
        bank.bound_abilities.len() >= 550,
        "expected >= 550 bound ability cast sounds, got {}",
        bank.bound_abilities.len()
    );
    assert!(
        attack_heroes >= 125,
        "expected >= 125/128 heroes with AttackLaunched sound bindings in SoundBank, got {attack_heroes}"
    );
    assert!(
        death_heroes >= 90,
        "expected >= 90/128 heroes with Death sound bindings in SoundBank, got {death_heroes}"
    );
    println!(
        "128-hero cook_pack OK: raw={} MiB, entries={}, heroes={}, units={}, ability_icons={}, ability_particles={} ({heroes_with_particles}/128 heroes, without={heroes_without_particles:?}), sound_bank(cast_abilities={}, attack_heroes={attack_heroes}/128, death_heroes={death_heroes}/128, clips={})",
        report.raw_bytes >> 20,
        report.total_entries,
        report.hero_count,
        report.unit_count,
        report.descriptor.hud_art.abilities.len(),
        report.descriptor.ability_particles.len(),
        bank.bound_abilities.len(),
        bank.catalog.clips().len(),
    );
}
