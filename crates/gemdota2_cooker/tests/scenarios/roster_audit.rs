use dotaoss_proto::{AbilityId, ItemId, RuneKind, UnitTemplateId};
use gemdota2_assets::{
    AssetState, Assets, BootDescriptor, BucketRole, Cache, Epoch, Link, MatchDescriptor, Pack,
    SoundBank, SourceSound, Tier, texture::Class,
};
use gemdota2_audio::{CONCEPTS, Cast, ClipId, Trigger, VoiceBank};
use gemdota2_cooker::{
    CookOptions, HeroSelection, MapChoice, Plan, all_hero_kits, model,
    pack_cache::{Limits, PackCache, default_root},
};
use std::collections::{BTreeMap, BTreeSet};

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

#[test]
fn all_128_heroes_resolve_cast_and_channel_animations_in_cooked_graphs() {
    let install = super::install();
    let catalog = super::catalog();

    assert_eq!(dotaoss_core::HEROES.len(), 128);
    let mut heroes_checked = 0usize;
    let mut resolved_casts = 0usize;
    let mut resolved_channels = 0usize;
    let mut missing_cast_heroes = Vec::new();
    let mut missing_channel_abilities = Vec::new();

    for hero_def in &dotaoss_core::HEROES {
        let key = hero_def.key;
        let tmpl = catalog
            .named(key)
            .unwrap_or_else(|| panic!("hero missing in catalog: {key}"));
        let base_path = tmpl
            .model
            .as_deref()
            .unwrap_or_else(|| panic!("missing base Model for {key}"));
        let bytes = install
            .read(&format!("{base_path}_c"))
            .unwrap_or_else(|e| panic!("missing compiled model {base_path}_c: {e:?}"));
        let res = heatel::Resource::parse(&bytes).expect("parse hero vmdl_c");
        let graph = gemdota2_anim::SequenceGraph::read(&res)
            .unwrap_or_else(|e| panic!("SequenceGraph::read failed for {key}: {e:?}"));

        let hero_short = key.strip_prefix("npc_dota_hero_").unwrap_or(key);
        let mut hero_cast_hits = 0usize;
        for row in &tmpl.anim.casts {
            let behavior = row.behavior.as_deref().unwrap_or("");
            let is_channel = behavior.contains("DOTA_ABILITY_BEHAVIOR_CHANNELLED");
            let override_present = row
                .cast
                .as_deref()
                .and_then(|c| c.strip_prefix("ACT_DOTA_CAST_ABILITY_"))
                .and_then(|num| graph.activity(&format!("ACT_DOTA_OVERRIDE_ABILITY_{num}")))
                .is_some();
            let cast_present = row
                .cast
                .as_deref()
                .is_some_and(|c| c != "ACT_INVALID" && graph.activity(c).is_some());
            let named_present = row
                .ability
                .strip_prefix(hero_short)
                .and_then(|rest| rest.strip_prefix('_'))
                .map(|suffix| format!("ACT_DOTA_CAST_{}", suffix.to_ascii_uppercase()))
                .is_some_and(|act| graph.activity(&act).is_some());
            let has_cast = override_present || cast_present || named_present;
            if has_cast {
                hero_cast_hits += 1;
                resolved_casts += 1;
            }
            if is_channel {
                let explicit_chan = row
                    .channel
                    .as_deref()
                    .is_some_and(|c| c != "ACT_INVALID" && graph.activity(c).is_some());
                let derived_chan = row
                    .cast
                    .as_deref()
                    .and_then(|c| c.strip_prefix("ACT_DOTA_CAST_ABILITY_"))
                    .and_then(|num| graph.activity(&format!("ACT_DOTA_CHANNEL_ABILITY_{num}")))
                    .is_some();
                let named_chan = row
                    .ability
                    .strip_prefix(hero_short)
                    .and_then(|rest| rest.strip_prefix('_'))
                    .map(|suffix| format!("ACT_DOTA_CHANNEL_{}", suffix.to_ascii_uppercase()))
                    .is_some_and(|act| graph.activity(&act).is_some());
                if explicit_chan || derived_chan || named_chan || has_cast {
                    resolved_channels += 1;
                } else {
                    missing_channel_abilities.push(format!("{key}::{}", row.ability));
                }
            }
        }
        if hero_cast_hits == 0 {
            missing_cast_heroes.push(key.to_owned());
        }
        heroes_checked += 1;
    }

    assert_eq!(heroes_checked, 128);
    // In Dota 7029, Io/Wisp is the sole orb hero with ACT_INVALID on all cast activities.
    assert_eq!(
        missing_cast_heroes,
        vec!["npc_dota_hero_wisp".to_owned()],
        "expected exact 127/128 heroes resolving cast animations in build 7029"
    );
    assert!(
        resolved_casts >= 350,
        "expected >=350 resolved hero cast bindings across 128 heroes, got {resolved_casts}"
    );
    assert!(
        resolved_channels >= 15,
        "expected >=15 resolved channeled hero abilities across 128 heroes, got {resolved_channels}"
    );
    assert!(
        missing_channel_abilities.len() <= 5,
        "too many unresolved channeled hero abilities ({}): {missing_channel_abilities:?}",
        missing_channel_abilities.len()
    );
    println!(
        "128-hero cast/channel animation audit OK: heroes={heroes_checked}, resolved_casts={resolved_casts}, resolved_channels={resolved_channels}, unresolved_channel_notes={missing_channel_abilities:?}"
    );
}

fn audit_pack(opts: &CookOptions) -> (BootDescriptor, MatchDescriptor, Pack, Cache) {
    let packs = PackCache::new(default_root().join(".audit"), Limits::full());
    let cache = Cache::new(packs.pack(opts).expect("cook a pack of all 128 heroes"));
    let pack = cache.open_current().expect("open the pack");
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let descriptors = [
        pack.boot_descriptor_key()
            .and_then(|key| pack.request(key, assets.epoch())),
        pack.match_descriptor_key()
            .and_then(|key| pack.request(key, assets.epoch())),
    ];
    for request in descriptors {
        let request = request.expect("the pack has both descriptors");
        let loaded = cache.load(&pack, request).expect("load a descriptor");
        assets.publish(loaded).expect("publish a descriptor");
    }
    let boot = assets.boot_descriptor(&pack).expect("boot descriptor");
    let of_match = assets.match_descriptor(&pack).expect("match descriptor");
    (boot.clone(), of_match.clone(), pack, cache)
}

/// Systems a hero of build 7029 shows out of the folder of another. The game's code for an ability,
/// item or modifier of that hero names each of them.
const BORROWED: [(&str, &str); 31] = [
    (
        "npc_dota_hero_abyssal_underlord",
        "hero_enigma/enigma_black_hole_scepter_pull_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_abyssal_underlord",
        "hero_omniknight/omniknight_degen_aura_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_abyssal_underlord",
        "hero_undying/undying_tombstone.vpcf_c",
    ),
    (
        "npc_dota_hero_brewmaster",
        "hero_batrider/batrider_flamebreak_dummy.vpcf_c",
    ),
    (
        "npc_dota_hero_brewmaster",
        "hero_jakiro/jakiro_liquid_fire_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_brewmaster",
        "hero_jakiro/jakiro_liquid_fire_explosion.vpcf_c",
    ),
    (
        "npc_dota_hero_centaur",
        "hero_brewmaster/brewmaster_thunder_clap_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_death_prophet",
        "hero_viper/viper_nethertoxin_proj_dummy.vpcf_c",
    ),
    (
        "npc_dota_hero_earth_spirit",
        "hero_morphling/morphling_replicate_overhead_timer.vpcf_c",
    ),
    (
        "npc_dota_hero_ember_spirit",
        "hero_brewmaster/brewmaster_fire_immolation_child.vpcf_c",
    ),
    ("npc_dota_hero_huskar", "hero_axe/axe_beserkers_call.vpcf_c"),
    (
        "npc_dota_hero_invoker",
        "hero_enigma/enigma_black_hole_scepter_pull_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_lina",
        "hero_jakiro/jakiro_liquid_fire_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_magnataur",
        "hero_brewmaster/brewmaster_thunder_clap_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_marci",
        "hero_keeper_of_the_light/keeper_of_the_light_recall_poof.vpcf_c",
    ),
    (
        "npc_dota_hero_mars",
        "hero_brewmaster/brewmaster_thunder_clap_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_mars",
        "hero_jakiro/jakiro_liquid_fire_debuff.vpcf_c",
    ),
    ("npc_dota_hero_muerta", "hero_pugna/pugna_decrepify.vpcf_c"),
    (
        "npc_dota_hero_nevermore",
        "hero_lone_druid/lone_druid_savage_roar_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_pangolier",
        "hero_centaur/centaur_warstomp.vpcf_c",
    ),
    (
        "npc_dota_hero_primal_beast",
        "hero_alchemist/alchemist_unstable_concoction_explosion.vpcf_c",
    ),
    (
        "npc_dota_hero_riki",
        "hero_brewmaster/brewmaster_thunder_clap_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_shredder",
        "hero_batrider/batrider_flamebreak_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_snapfire",
        "hero_life_stealer/life_stealer_infested_unit.vpcf_c",
    ),
    (
        "npc_dota_hero_spectre",
        "hero_lone_druid/lone_druid_savage_roar_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_techies",
        "hero_brewmaster/brewmaster_thunder_clap_debuff.vpcf_c",
    ),
    (
        "npc_dota_hero_tiny",
        "hero_rubick/rubick_tree_linear_proj.vpcf_c",
    ),
    (
        "npc_dota_hero_visage",
        "hero_earth_spirit/earthspirit_petrify_debuff_stoned.vpcf_c",
    ),
    (
        "npc_dota_hero_weaver",
        "hero_brewmaster/brewmaster_thunder_clap_debuff.vpcf_c",
    ),
    ("npc_dota_hero_zuus", "hero_zeus/zeus_cloud.vpcf_c"),
    ("npc_dota_hero_zuus", "hero_zeus/zues_kill_empty.vpcf_c"),
];

/// The folder of a hero that a particle system is in.
fn hero_folder(system: &str) -> Option<&str> {
    let inside = system.strip_prefix("particles/units/heroes/")?;
    Some(inside.split_once('/')?.0)
}

/// Those of the `(hero, system)` pairs that are in another folder than most of that hero's are, by
/// the ends of their paths.
fn systems_of_other_heroes<'a>(pairs: &[(&'a str, &'a str)]) -> BTreeSet<(&'a str, &'a str)> {
    let mut folders: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for &(hero, system) in pairs {
        if let Some(folder) = hero_folder(system) {
            let count = folders.entry(hero).or_default().entry(folder).or_default();
            *count += 1;
        }
    }
    let own = |hero| {
        let counts = folders[hero].iter();
        counts.max_by_key(|(_, count)| **count).map(|(own, _)| *own)
    };
    let foreign = pairs.iter().filter(|(hero, system)| {
        let folder = hero_folder(system);
        folder.is_some() && folder != own(hero)
    });
    foreign
        .map(|&(hero, system)| {
            let inside = system.strip_prefix("particles/units/heroes/");
            (hero, inside.unwrap_or(system))
        })
        .collect()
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

    let (boot_desc, match_desc, pack, cache) = audit_pack(&opts);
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

    // Every hero has systems, nearly all of them its own, and what belongs to no hero has none of
    // a hero's.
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
    let mut particles_by_ability: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut of_heroes = Vec::new();
    let mut borrowed = Vec::new();
    for b in &match_desc.ability_particles {
        assert!(pack.key(b.set).is_some(), "{} was not cooked", b.path);
        if AbilityId::from_key(&b.ability).is_none() {
            continue;
        }
        let systems = particles_by_ability.entry(&b.ability).or_default();
        systems.push(b.path.as_str());
        if let Some(owner) = owner_of(&b.ability) {
            of_heroes.push((owner, b.path.as_str()));
        } else if hero_folder(&b.path).is_some() {
            borrowed.push(b.ability.as_str());
        }
    }
    assert_eq!(
        borrowed,
        ["miniboss_alleviation"],
        "abilities of no hero with a system of one"
    );
    assert_eq!(
        systems_of_other_heroes(&of_heroes),
        BTreeSet::from(BORROWED),
        "systems of another hero than their ability"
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

    // Regression pins: abilities whose names are like those of others.
    let systems = |ability: &str| {
        particles_by_ability
            .get(ability)
            .cloned()
            .unwrap_or_default()
    };
    let has = |ability: &str, word: &str| systems(ability).iter().any(|path| path.contains(word));
    assert!(has("crystal_maiden_frostbite", "frostbite"));
    assert!(!has("crystal_maiden_frostbite", "clone"));
    assert!(has("phantom_lancer_doppelwalk", "doppleganger"));
    assert!(!has("phantom_lancer_doppelwalk", "death"));
    let harpy = systems("harpy_storm_chain_lightning");
    assert!(!harpy.is_empty(), "the harpy has no lightning");
    for path in &harpy {
        assert!(
            path.starts_with("particles/neutral_fx/"),
            "a creep has {path}"
        );
    }
    assert!(has(
        "spawnlord_master_stomp",
        "neutral_fx/neutral_prowler_shaman_stomp"
    ));

    // Verify SoundBank decodes cleanly with exact Dota 7029 hero attack/death/cast counts.
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let mut read_bank = |link: Link<SoundBank>| -> Vec<u8> {
        let key = pack.key(link).expect("bank key");
        let req = pack.request(key, assets.epoch()).expect("bank req");
        if assets.is_request_pending(req) {
            let completion = cache.load(&pack, req).expect("load SoundBank bundle");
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
        (35_139, occasions),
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
    let abilities = |role| bank.bindings.subjects(role).filter_map(AbilityId::from_key);
    let cast: BTreeSet<AbilityId> = abilities(Trigger::AbilityCast).collect();
    let results = bank.bindings.results().flat_map(abilities);
    let used: BTreeSet<AbilityId> = results.chain(cast.iter().copied()).collect();
    let cast_abilities = cast.len();
    assert_eq!(
        (cast_abilities, used.len()),
        (576, 594),
        "expected the exact abilities of Dota 7029 that sound as they are cast, and with those that \
         sound by what comes of it"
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
