use dotaoss_proto::{AbilityId, ItemId, RuneKind, UnitTemplateId};
use gemdota2_assets::{
    AssetState, Assets, BootDescriptor, BucketRole, Cache, EncodedBundle, Epoch, Link,
    MatchDescriptor, Pack, SoundBank, SourceSound, Tier, texture::Class,
};
use gemdota2_audio::{CONCEPTS, Cast, ClipId, Trigger, VoiceBank};
use gemdota2_cooker::{
    CookOptions, HeroSelection, MapChoice, Plan, ability_specific_words, all_hero_kits,
    cook_cache_key_hex, cook_pack, model,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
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

    assert_eq!(
        max_hero_bones, 270,
        "expected Dota 7029 max hero bones == 270 (Bex)"
    );
    assert_eq!(
        total_wearables, 583,
        "expected 583 default wearables across 128 heroes"
    );
    assert_eq!(
        max_wearable_bones, 164,
        "expected max wearable bones == 164 (Void Spirit)"
    );

    // Core map entities (`UnitTemplateId` excluding the two non-rendered map-entity fountain triggers).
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
    assert_eq!(
        core_units_checked, 335,
        "expected 335 core unit templates verified"
    );
    println!(
        "128-hero & core unit audit OK: 128 heroes, {total_wearables} wearables (max_hero_bones={max_hero_bones}, max_wearable_bones={max_wearable_bones}), {core_units_checked} core unit templates (max_unit_bones={max_unit_bones})"
    );
}

fn open_or_cook_audit_pack(
    opts: &CookOptions,
) -> (
    BootDescriptor,
    MatchDescriptor,
    Pack,
    Option<Cache>,
    Option<Vec<EncodedBundle>>,
) {
    if let Some(cache_root) = std::env::var_os("GEMDOTA_PACK_CACHE").filter(|v| !v.is_empty())
        && let Ok(key_hex) = cook_cache_key_hex(opts)
    {
        let entry_dir = PathBuf::from(&cache_root).join(".audit").join(&key_hex);
        let ready = entry_dir.join(".ready");
        if ready.is_file() {
            let cache = Cache::new(&entry_dir);
            if let Ok(pack) = cache.open_current() {
                let mut assets = Assets::new(&pack, Epoch::new(1));
                let mut ok = true;
                for key_opt in [
                    pack.boot_descriptor_key()
                        .map(|k| pack.request(k, assets.epoch())),
                    pack.match_descriptor_key()
                        .map(|k| pack.request(k, assets.epoch())),
                ] {
                    if let Some(Some(req)) = key_opt {
                        if let Ok(comp) = cache.load(&pack, req) {
                            if assets.publish(comp).is_err() {
                                ok = false;
                            }
                        } else {
                            ok = false;
                        }
                    }
                }
                if ok
                    && let (Some(bd), Some(md)) = (
                        assets.boot_descriptor(&pack),
                        assets.match_descriptor(&pack),
                    )
                {
                    return (bd.clone(), md.clone(), pack, Some(cache), None);
                }
            }
        }
        let report = cook_pack(opts).expect("cook_pack for all 128 heroes");
        let tmp_dir = PathBuf::from(&cache_root)
            .join(".audit")
            .join(format!(".tmp-{key_hex}-{}", std::process::id()));
        drop(fs::remove_dir_all(&tmp_dir));
        if fs::create_dir_all(&tmp_dir).is_ok() {
            let tmp_cache = Cache::new(&tmp_dir);
            if tmp_cache.store_encoded(&report.cooked.store).is_ok()
                && fs::write(tmp_dir.join(".ready"), format!("{key_hex}\n")).is_ok()
            {
                drop(fs::rename(&tmp_dir, &entry_dir));
            }
            drop(fs::remove_dir_all(&tmp_dir));
        }
        let pack =
            Pack::open(&report.cooked.store.manifest, report.cooked.identity).expect("open pack");
        return (
            report.boot_descriptor,
            report.match_descriptor,
            pack,
            None,
            Some(report.cooked.store.bundles),
        );
    }
    let report = cook_pack(opts).expect("cook_pack for all 128 heroes");
    let pack =
        Pack::open(&report.cooked.store.manifest, report.cooked.identity).expect("open pack");
    (
        report.boot_descriptor,
        report.match_descriptor,
        pack,
        None,
        Some(report.cooked.store.bundles),
    )
}

fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let (mut i, mut j, mut edits) = (0usize, 0usize, 0u8);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else {
            edits += 1;
            if edits > 1 {
                return false;
            }
            if short.len() == long.len() {
                i += 1;
                j += 1;
            } else {
                j += 1;
            }
        }
    }
    true
}

#[test]
fn cook_pack_all_128_heroes_covers_icons_particles_and_sound_bank() {
    let mut opts = CookOptions::for_map(super::dota_dir(), MapChoice::Dota, HeroSelection::All);
    opts.skip_mips = 2;
    opts.include_world = false;
    opts.include_all_units = true;
    opts.include_hud = true;
    opts.include_particles = true;
    opts.include_audio = true;

    let (boot_desc, match_desc, pack, cache, mem_bundles) = open_or_cook_audit_pack(&opts);
    assert_eq!(
        boot_desc.hero_art.len(),
        128,
        "expected all 128 heroes in BootDescriptor::hero_art"
    );
    for h in &boot_desc.hero_art {
        assert!(
            h.portrait.is_some() && h.selection_portrait.is_some() && h.minimap_icon.is_some(),
            "incomplete hero HUD icons for HeroId({})",
            h.hero_id
        );
    }

    let kits = all_hero_kits();
    let icon_ids: BTreeSet<u16> = match_desc.ability_icons.iter().map(|a| a.id).collect();
    let mut missing_hero_ability_icons = Vec::new();
    let mut ability_owner: BTreeMap<&str, &str> = BTreeMap::new();
    for kit in &kits {
        for &(ab_id, ab_key) in &kit.visible_abilities {
            if !icon_ids.contains(&ab_id.0) {
                missing_hero_ability_icons.push((kit.key, ab_key));
            }
        }
        for &ab_key in &kit.core_abilities {
            ability_owner.entry(ab_key).or_insert(kit.key);
        }
    }
    assert!(
        missing_hero_ability_icons.is_empty(),
        "missing cooked HUD icons for {} hero abilities: {missing_hero_ability_icons:?}",
        missing_hero_ability_icons.len()
    );

    // Verify per-hero particle coverage AND enforce that EVERY bound particle shares an
    // ability-specific word (or exact match) and ownerless abilities never bind hero effects.
    let hero_prefixes: Vec<(String, String, &'static str)> = kits
        .iter()
        .filter_map(|kit| {
            let short = kit.key.split_once("_hero_")?.1.to_ascii_lowercase();
            let compact = short.replace('_', "");
            Some((format!("{short}_"), format!("{compact}_"), kit.key))
        })
        .collect();
    let owner_of = |ab: &str| -> Option<&str> {
        ability_owner.get(ab).copied().or_else(|| {
            hero_prefixes
                .iter()
                .find(|(p, c, _)| ab.starts_with(p.as_str()) || ab.starts_with(c.as_str()))
                .map(|(_, _, key)| *key)
        })
    };
    let mut particles_by_ability: BTreeMap<&str, &str> = BTreeMap::new();
    let mut bad_bindings = Vec::new();
    for b in &match_desc.ability_particles {
        particles_by_ability.insert(b.ability.as_str(), b.path.as_str());
        let owner = owner_of(&b.ability);
        if owner.is_none() && !b.path.starts_with("particles/neutral_fx/") {
            bad_bindings.push(format!(
                "ownerless ability {} bound outside particles/neutral_fx/: {}",
                b.ability, b.path
            ));
            continue;
        }
        let words = ability_specific_words(&b.ability, owner);
        let lower = b.path.to_ascii_lowercase();
        let file = lower.rsplit('/').next().unwrap_or(&lower);
        let stem = file
            .strip_suffix(".vpcf_c")
            .or_else(|| file.strip_suffix(".vpcf"))
            .unwrap_or(file);
        let tokens: Vec<&str> = stem.split('_').filter(|t| !t.is_empty()).collect();
        let compact = b.ability.to_ascii_lowercase().replace('_', "");
        let file_compact = stem.replace('_', "");
        let exact =
            stem.contains(&b.ability.to_ascii_lowercase()) || file_compact.contains(&compact);
        let shares_word = exact
            || words.iter().any(|w| {
                stem.contains(w.as_str())
                    || (owner.is_some()
                        && w.len() >= 5
                        && tokens
                            .iter()
                            .any(|&t| t.len() >= 5 && within_one_edit(w, t)))
            });
        if !shares_word {
            bad_bindings.push(format!(
                "{} (owner={owner:?}, words={words:?}) -> {}",
                b.ability, b.path
            ));
        }
    }
    assert!(
        bad_bindings.is_empty(),
        "found {} unrelated ability->particle bindings: {:?}",
        bad_bindings.len(),
        &bad_bindings[..bad_bindings.len().min(20)]
    );

    let heroes_without_particles: Vec<&str> = kits
        .iter()
        .filter(|kit| {
            !kit.core_abilities
                .iter()
                .any(|ab_key| particles_by_ability.contains_key(ab_key))
        })
        .map(|kit| kit.key)
        .collect();
    assert!(
        heroes_without_particles.is_empty(),
        "expected all 128/128 heroes with bound ability particles, missing: {heroes_without_particles:?}"
    );

    // Regression pins: verify exact non-hero-word matching, exact > children ranking,
    // and neutral_fx isolation.
    let cm_frostbite = particles_by_ability
        .get("crystal_maiden_frostbite")
        .copied()
        .expect("crystal_maiden_frostbite particle");
    assert!(
        cm_frostbite.contains("frostbite") && !cm_frostbite.contains("clone"),
        "crystal_maiden_frostbite bound wrong effect: {cm_frostbite}"
    );
    let pl_doppelwalk = particles_by_ability
        .get("phantom_lancer_doppelwalk")
        .copied()
        .expect("phantom_lancer_doppelwalk particle");
    assert!(
        pl_doppelwalk.contains("doppelwalk") && !pl_doppelwalk.contains("death"),
        "phantom_lancer_doppelwalk bound wrong effect: {pl_doppelwalk}"
    );
    let harpy_lightning = particles_by_ability
        .get("harpy_storm_chain_lightning")
        .copied()
        .expect("harpy_storm_chain_lightning particle");
    assert!(
        harpy_lightning.starts_with("particles/neutral_fx/harpy_chain_lightning"),
        "harpy_storm_chain_lightning must bind neutral_fx, got: {harpy_lightning}"
    );
    if let Some(stomp) = particles_by_ability.get("spawnlord_master_stomp") {
        assert!(
            stomp.starts_with("particles/neutral_fx/"),
            "spawnlord_master_stomp must never bind a hero effect, got: {stomp}"
        );
    }

    // Verify SoundBank decodes cleanly with exact Dota 7029 hero attack/death/cast counts.
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let mut read_bank = |link: Link<SoundBank>| -> Vec<u8> {
        let key = pack.key(link).expect("bank key");
        let req = pack.request(key, assets.epoch()).expect("bank req");
        if assets.is_request_pending(req) {
            let completion = match (&cache, &mem_bundles) {
                (Some(c), _) => c.load(&pack, req).expect("load cached SoundBank bundle"),
                (_, Some(bundles)) => pack
                    .decode(req, &bundles[req.ordinal()].bytes)
                    .expect("decode SoundBank bundle"),
                _ => unreachable!(),
            };
            assets
                .publish(completion)
                .expect("publish SoundBank bundle");
        }
        let AssetState::Ready(bank) = assets.get(key) else {
            panic!("SoundBank not ready");
        };
        bank.bytes.to_vec()
    };
    let bank_link = boot_desc.sound_bank.expect("cooked SoundBank must exist");
    let bank = gemdota2_audio::SoundBank::decode(&read_bank(bank_link)).expect("decode SoundBank");
    let missing_attack: Vec<&str> = dotaoss_core::HEROES
        .iter()
        .filter(|h| {
            bank.bindings
                .events(gemdota2_audio::Trigger::AttackLaunched, h.key)
                .next()
                .is_none()
        })
        .map(|h| h.key)
        .collect();
    let missing_death: Vec<&str> = dotaoss_core::HEROES
        .iter()
        .filter(|h| {
            bank.bindings
                .events(gemdota2_audio::Trigger::Death, h.key)
                .next()
                .is_none()
        })
        .map(|h| h.key)
        .collect();
    let mute: Vec<&str> = std::iter::once("announcer")
        .chain(dotaoss_core::HEROES.iter().map(|h| h.key))
        .filter(|speaker| {
            let voice = Link::<SoundBank>::voice(speaker).expect("voice link");
            pack.key(voice).is_none()
        })
        .collect();
    assert_eq!(
        mute,
        Vec::<&str>::new(),
        "expected a voice bank for the announcer and all 128 heroes"
    );
    let heroes = || dotaoss_core::HEROES.iter().map(|hero| hero.key);
    let targets: BTreeSet<String> = heroes().map(str::to_owned).collect();
    let abilities = AbilityId::all().filter(|id| !id.is_retired());
    let items = ItemId::all().filter(|id| !id.is_retired());
    let things = abilities.filter_map(AbilityId::key);
    let things = things.chain(items.filter_map(ItemId::key));
    let things = things.chain(RuneKind::ALL.map(RuneKind::dota_constant));
    let things: BTreeSet<String> = things.map(str::to_owned).collect();
    let mut lines = 0;
    let mut speakers: BTreeMap<&str, usize> = BTreeMap::new();
    for hero in heroes() {
        let voice = Link::<SoundBank>::voice(hero).expect("voice link");
        let voice = VoiceBank::decode(&read_bank(voice)).expect("decode voice bank");
        let said = voice.books[0].candidates(Cast::Hero {
            class: hero,
            targets: &targets,
            things: &things,
        });
        lines += said.len();
        let concepts: BTreeSet<usize> = said.iter().map(|line| line.concept).collect();
        for concept in concepts {
            *speakers.entry(CONCEPTS[concept]).or_default() += 1;
        }
    }
    let occasions = BTreeMap::from([
        ("TLK_DOTA_ATTACK", 127),
        ("TLK_DOTA_BOTTLING", 125),
        ("TLK_DOTA_CAST_EXECUTE", 104),
        ("TLK_DOTA_CAST_ORDER", 118),
        ("TLK_DOTA_COOLDOWN", 127),
        ("TLK_DOTA_CUSTOM", 125),
        ("TLK_DOTA_DEATH", 126),
        ("TLK_DOTA_DEFEAT", 126),
        ("TLK_DOTA_DENY", 128),
        ("TLK_DOTA_KILL", 127),
        ("TLK_DOTA_LAST_HIT", 127),
        ("TLK_DOTA_LEVELUP", 127),
        ("TLK_DOTA_MOVE", 128),
        ("TLK_DOTA_NO_MANA", 127),
        ("TLK_DOTA_PAIN", 126),
        ("TLK_DOTA_POWERUP", 127),
        ("TLK_DOTA_PURCHASE", 123),
        ("TLK_DOTA_RESPAWN", 125),
        ("TLK_DOTA_SPAWN", 127),
        ("TLK_DOTA_VICTORY", 126),
    ]);
    assert_eq!(
        (lines, speakers),
        (35_076, occasions),
        "expected every line of Dota 7029 that a client can call for, and how many heroes have one for each occasion"
    );
    let lies_with_a_hero = |clip: ClipId| {
        let link = Link::<SourceSound>::sound(bank.catalog.path(clip)).expect("sound link");
        let held = pack
            .key(link)
            .and_then(|key| pack.request(key, Epoch::new(1)));
        held.is_some_and(|held| pack.buckets()[held.ordinal()].role == BucketRole::Hero)
    };
    let misplaced: Vec<&str> = dotaoss_core::NEUTRAL_ABILITIES
        .iter()
        .map(|creep| creep.def.key)
        .filter(|key| {
            let mut clips = BTreeSet::new();
            for role in Trigger::ABILITY {
                let events = bank.bindings.events(role, key);
                for event in events.filter_map(|name| bank.catalog.event(name)) {
                    bank.catalog.reachable_clips(event, &mut clips);
                }
            }
            clips.into_iter().any(lies_with_a_hero)
        })
        .collect();
    assert_eq!(
        misplaced,
        Vec::<&str>::new(),
        "a creep casts these with no hero around, so no hero may hold their sounds"
    );
    // Stock still names some abilities that are gone from the game.
    let cast = bank.bindings.subjects(Trigger::AbilityCast);
    let cast_abilities = cast.filter_map(AbilityId::from_key).count();
    assert_eq!(
        cast_abilities, 567,
        "expected exact 567 bound ability cast sounds in Dota 7029 SoundBank"
    );
    assert_eq!(
        missing_attack,
        vec!["npc_dota_hero_huskar", "npc_dota_hero_troll_warlord"],
        "expected exact 126/128 heroes with AttackLaunched bindings in Dota 7029"
    );
    assert_eq!(
        128 - missing_death.len(),
        96,
        "expected exact 96/128 heroes with Death bindings (32 heroes lack .Death in 7029; missing={})",
        missing_death.len()
    );
    println!(
        "128-hero cook_pack OK: heroes=128, ability_icons={}, ability_particles={} (128/128 heroes), sound_bank(cast_abilities={cast_abilities}, attack_heroes=126/128 [missing={missing_attack:?}], death_heroes=96/128, clips={})",
        match_desc.ability_icons.len(),
        match_desc.ability_particles.len(),
        bank.catalog.clips().len(),
    );
}
