use gemdota2_assets::{AssetState, Assets, Epoch, HeroId, Pack, Selection, Tier, texture::Class};
use gemdota2_cooker::Plan;
use heatel::model::ModelRig;

#[test]
fn default_weapons_styles_and_personas_follow_the_item_registry() {
    let install = super::install();
    let templates = super::catalog();
    let cosmetics = super::cosmetics();
    let hero = |id| templates.hero(HeroId::new(id).unwrap()).unwrap();
    let mut plan = Plan::new(Tier::Bc, 0);
    let weapon = |id| Selection::new(id, 0).unwrap();
    let axe = hero(2);
    let ordinary = cosmetics.assemble(install, axe, &[], &mut plan).unwrap();
    let blade = ordinary
        .equipment
        .iter()
        .find(|part| part.slot == "weapon")
        .unwrap();
    assert_eq!(blade.selection, weapon(2));
    let part = blade.wearable.as_ref().unwrap();
    let expected = install
        .resource("models/heroes/axe/axe_weapon.vmdl", |r| {
            Ok(ModelRig::read(r)?)
        })
        .unwrap();
    let base = install
        .resource("models/heroes/axe/axe.vmdl", |r| Ok(ModelRig::read(r)?))
        .unwrap();
    assert_eq!(
        part.bone_merge
            .iter()
            .map(|i| i.map(usize::from))
            .collect::<Vec<_>>(),
        expected.bone_merge_map(&base)
    );
    let portrait = ordinary.portrait.unwrap();
    assert_eq!(portrait.fov, 17.0);
    assert_eq!(portrait.position, [166.15, -166.83, 60.25]);
    let cape = Selection::new(8468, 1).unwrap();
    let styled = cosmetics
        .assemble(install, axe, &[cape], &mut plan)
        .unwrap();
    assert_eq!(
        styled
            .equipment
            .iter()
            .find(|v| v.selection == cape)
            .unwrap()
            .wearable
            .as_ref()
            .unwrap()
            .skin,
        1
    );
    let alternate = plan
        .particle(
            "particles/econ/items/axe/axe_cinder/axe_cinder_ambient_alt.vpcf",
            Class::Hero,
        )
        .unwrap();
    let default = plan
        .particle(
            "particles/econ/items/axe/axe_cinder/axe_cinder_ambient.vpcf",
            Class::Hero,
        )
        .unwrap();
    assert!(styled.changes.iter().any(|v| v.particle == Some(alternate)));
    assert!(!styled.changes.iter().any(|v| v.particle == Some(default)));
    let persona = cosmetics
        .assemble(install, axe, &[weapon(31367)], &mut plan)
        .unwrap();
    assert_eq!(
        persona.base.model,
        plan.model(
            "models/items/axe/axe_carnival/axe_carnival_base.vmdl",
            Class::Hero
        )
        .unwrap()
    );
    assert!(persona.equipment.iter().any(|v| v.selection == weapon(896)));
    assert!(!persona.equipment.iter().any(|v| v.selection == weapon(2)));
    let swapped = cosmetics
        .assemble(install, axe, &[weapon(12964)], &mut plan)
        .unwrap();
    assert_eq!(swapped.scale.q16(), 67502);
    assert!(
        swapped
            .changes
            .iter()
            .any(|m| m.kind == "activity" && m.modifier == "ti9")
    );
    assert!(
        cosmetics
            .assemble(install, axe, &[weapon(47)], &mut plan)
            .is_err()
    );
    let mut plan = Plan::new(Tier::Bc, 0);
    let void = cosmetics
        .assemble(install, hero(41), &[], &mut plan)
        .unwrap();
    assert_eq!(
        void.equipment
            .iter()
            .map(|e| e.selection.id())
            .collect::<Vec<_>>(),
        [15, 90, 91, 92, 93]
    );
    let root = plan.appearance(void).unwrap();
    let cook = plan.cook(install, [1; 32]).unwrap();
    assert!(cook.missing.is_empty(), "{:?}", cook.missing);
    let pack = Pack::open(&cook.store.manifest, cook.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let key = pack.key(root).unwrap();
    for req in pack.closure(key, assets.epoch()).unwrap() {
        assets
            .publish(
                pack.decode(req, &cook.store.bundles[req.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(appearance) = assets.get(key) else {
        panic!("missing loadout")
    };
    // ModelScale 0.9, drawn 1.12 times as large.
    assert_eq!(appearance.scale.q16(), 66060);
    assert_eq!(assets.census().pending, 0);
}

#[test]
fn observer_and_sentry_wards_cook_distinct_skins_and_ambient_wearables() {
    let install = super::install();
    let catalog = super::catalog();
    let cosmetics = super::cosmetics();
    let mut plan = Plan::new(Tier::Bc, 0);

    let observer_tpl = catalog
        .named("npc_dota_observer_wards")
        .expect("observer ward template");
    let sentry_tpl = catalog
        .named("npc_dota_sentry_wards")
        .expect("sentry ward template");
    assert_eq!(observer_tpl.skin, 0);
    assert_eq!(sentry_tpl.skin, 1);
    assert_eq!(observer_tpl.wearables, vec![7555]);
    assert_eq!(sentry_tpl.wearables, vec![7556]);

    let observer = cosmetics
        .assemble(install, observer_tpl, &[], &mut plan)
        .expect("assemble observer ward");
    let sentry = cosmetics
        .assemble(install, sentry_tpl, &[], &mut plan)
        .expect("assemble sentry ward");
    assert_eq!(observer.base.model, sentry.base.model);
    assert_eq!(observer.base.skin, 0);
    assert_eq!(sentry.base.skin, 1);
    let observer_fx: Vec<&str> = observer
        .worn_effects
        .iter()
        .map(|e| e.system.path.as_str())
        .collect();
    let sentry_fx: Vec<&str> = sentry
        .worn_effects
        .iter()
        .map(|e| e.system.path.as_str())
        .collect();
    assert_eq!(observer_fx, vec!["particles/items2_fx/ward.vpcf"]);
    assert_eq!(sentry_fx, vec!["particles/items2_fx/ward_true_sight.vpcf"]);

    // Verify both skin 0 and skin 1 materials actually cook into the shared ward model.
    let obs_root = plan.appearance(observer).expect("obs appearance");
    let sen_root = plan.appearance(sentry).expect("sen appearance");
    let cook = plan.cook(install, [2; 32]).expect("cook wards");
    assert!(cook.missing.is_empty(), "{:?}", cook.missing);
    let pack = Pack::open(&cook.store.manifest, cook.identity).expect("open ward pack");
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let mut published = std::collections::BTreeSet::new();
    for root in [obs_root, sen_root] {
        let key = pack.key(root).expect("ward appearance key");
        for req in pack.closure(key, assets.epoch()).expect("ward closure") {
            if !published.insert(req.ordinal()) {
                continue;
            }
            assets
                .publish(
                    pack.decode(req, &cook.store.bundles[req.ordinal()].bytes)
                        .expect("decode ward bundle"),
                )
                .expect("publish ward bundle");
        }
    }
    let AssetState::Ready(obs_app) = assets.get(pack.key(obs_root).unwrap()) else {
        panic!("missing observer appearance");
    };
    let AssetState::Ready(sen_app) = assets.get(pack.key(sen_root).unwrap()) else {
        panic!("missing sentry appearance");
    };
    let AssetState::Ready(ward_model) = assets.get(pack.key(obs_app.base.model).unwrap()) else {
        panic!("missing shared ward model");
    };
    assert!(
        ward_model.skins.len() >= 2
            && !ward_model.skins[0].materials.is_empty()
            && !ward_model.skins[1].materials.is_empty()
            && ward_model.skins[0].materials != ward_model.skins[1].materials,
        "shared default_ward.vmdl must cook distinct materials for skin 0 and skin 1"
    );
    assert_eq!(obs_app.base.skin, 0);
    assert_eq!(sen_app.base.skin, 1);

    // Numbered non-hero variants also pick up their declared default wearable ambient effect.
    let mut variant_plan = Plan::new(Tier::Bc, 0);
    let ward1_tpl = catalog
        .named("npc_dota_shadow_shaman_ward_1")
        .expect("shadow shaman ward 1");
    let ward1 = cosmetics
        .assemble(install, ward1_tpl, &[], &mut variant_plan)
        .expect("assemble shadow shaman ward 1");
    assert!(
        ward1.worn_effects.iter().any(|e| {
            e.system.path
                == "particles/units/heroes/hero_shadowshaman/shadowshaman_ward_ambient.vpcf"
        }),
        "numbered non-hero unit should receive its npc_units.txt wearable ambient effect"
    );

    // Undying Tombstone and Pugna Nether Ward each carry exactly one ambient FX via wearables.
    for (unit_name, expected_fx) in [
        (
            "npc_dota_unit_tombstone4",
            "particles/units/heroes/hero_undying/undying_tombstone_ambient.vpcf",
        ),
        (
            "npc_dota_pugna_nether_ward",
            "particles/units/heroes/hero_pugna/pugna_ward_ambient.vpcf",
        ),
    ] {
        let tpl = catalog.named(unit_name).expect("unit template");
        let assembled = cosmetics
            .assemble(install, tpl, &[], &mut variant_plan)
            .expect("assemble summon");
        let fx: Vec<&str> = assembled
            .worn_effects
            .iter()
            .map(|e| e.system.path.as_str())
            .collect();
        assert_eq!(fx, vec![expected_fx], "{unit_name} wearable ambient FX");
    }
}

#[test]
fn scoped_pack_cooks_hidden_objective_channel_icons() {
    let mut opts = gemdota2_cooker::CookOptions::for_map(
        super::dota_dir(),
        gemdota2_cooker::MapChoice::Dota,
        gemdota2_cooker::HeroSelection::List(vec!["npc_dota_hero_sven".to_owned()]),
    );
    opts.include_world = false;
    opts.include_audio = false;
    opts.include_all_units = false;
    opts.include_particles = false;
    opts.skip_mips = 1;
    let report = gemdota2_cooker::cook_pack(&opts).expect("cook scoped 1-hero pack");
    let cooked_ids: std::collections::BTreeSet<u16> = report
        .match_descriptor
        .ability_icons
        .iter()
        .map(|icon| icon.id)
        .collect();
    for key in [
        "ability_capture",
        "ability_lamp_use",
        "twin_gate_portal_warp",
    ] {
        let ab_id = dotaoss_proto::AbilityId::from_key(key).expect("objective ability id");
        assert!(
            cooked_ids.contains(&ab_id.0),
            "scoped pack must cook objective channel icon for {key} ({ab_id:?})"
        );
    }
}

/// `units_wear_what_they_declare`: verify that `wearable`, `ModelScale`, `skin`,
/// `HealthBarOffset`, and `RingRadius` from raw `scripts/npc/npc_units.txt` reach the cooked pack
/// for EVERY non-hero unit in the Dota 7.42a install (all 359 unit declarations), independent of
/// `Catalog`.
#[test]
fn all_npc_units_declare_wearables_scale_bar_and_ring_in_cooked_pack() {
    use gemdota2_assets::{Scale, dota_7029_constants::HERO_CLASSES};
    use heatel::keyvalues::Kv;
    use std::collections::{BTreeMap, BTreeSet};

    let install = super::install();

    // Parse raw `scripts/npc/npc_units.txt` (and any `#base` includes) directly — NEVER through
    // `Catalog`, so a parser regression in `Catalog` fails this test loudly.
    let mut visited = BTreeSet::new();
    let mut scripts: Vec<Kv> = Vec::new();
    let mut pending = vec!["scripts/npc/npc_units.txt".to_owned()];
    while let Some(path) = pending.pop() {
        if !visited.insert(path.clone()) || !install.contains(&path) {
            continue;
        }
        let raw_bytes = install.read(&path).expect("read unit script");
        let kv_text = heatel::keyvalues::text(&raw_bytes).expect("decode unit script");
        let parsed = heatel::keyvalues::parse_ordered(kv_text).expect("parse unit script");
        let parent_dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        for (_, include) in parsed.children().iter().filter(|(k, _)| k == "#base") {
            let inc = include.as_str().expect("string #base");
            let child = if parent_dir.is_empty() {
                inc.to_owned()
            } else {
                format!("{parent_dir}/{inc}")
            };
            if !visited.contains(&child) {
                pending.push(child);
            }
        }
        scripts.push(parsed);
    }
    scripts.reverse();

    let mut raw_defs: BTreeMap<&str, &Kv> = BTreeMap::new();
    for script in &scripts {
        for (name, node) in script.children_of("DOTAUnits") {
            if node.block().is_some() {
                raw_defs.insert(name.as_str(), node);
            }
        }
    }
    let root_doc = scripts.last().expect("npc_units.txt root");
    let raw_unit_names: Vec<&str> = root_doc
        .children_of("DOTAUnits")
        .iter()
        .filter(|(_, node)| node.block().is_some())
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        raw_unit_names.len(),
        359,
        "expected all 359 DOTAUnits declarations from Dota 7.42a npc_units.txt"
    );

    let unit_base = raw_defs
        .iter()
        .find_map(|(&k, &node)| k.ends_with("_base").then_some(node))
        .expect("npc_dota_units_base definition");
    let inherit_str = |start: &str, key: &str| -> Option<&str> {
        let mut cur = start;
        for _ in 0..64 {
            let node = raw_defs.get(cur)?;
            if let Some(val) = node.trimmed(key) {
                return Some(val);
            }
            let parent = node
                .nonempty("BaseClass")
                .filter(|p| raw_defs.contains_key(p))
                .or_else(|| node.nonempty("include_keys_from"))?;
            if parent == cur {
                return None;
            }
            cur = parent;
        }
        panic!("inheritance cycle on {start}.{key}");
    };
    let raw_length = |start: &str, key: &str| -> Option<i16> {
        let raw = inherit_str(start, key).or_else(|| unit_base.trimmed(key))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parsed: i16 = trimmed
            .parse()
            .unwrap_or_else(|e| panic!("bad {key}={trimmed:?} on {start}: {e}"));
        (parsed > 0).then_some(parsed)
    };
    let raw_skin = |start: &str| -> u16 {
        let mut cur = start;
        for _ in 0..64 {
            let Some(node) = raw_defs.get(cur) else {
                return 0;
            };
            if let Some((_, val)) = node
                .children()
                .iter()
                .rfind(|(k, _)| k.eq_ignore_ascii_case("skin"))
            {
                let trimmed = val.as_str().expect("string skin").trim();
                return if trimmed.is_empty() {
                    0
                } else {
                    trimmed
                        .parse::<u16>()
                        .unwrap_or_else(|e| panic!("bad skin={trimmed:?} on {start}: {e}"))
                };
            }
            let Some(parent) = node
                .nonempty("BaseClass")
                .filter(|p| raw_defs.contains_key(p))
                .or_else(|| node.nonempty("include_keys_from"))
            else {
                return 0;
            };
            if parent == cur {
                return 0;
            }
            cur = parent;
        }
        panic!("inheritance cycle on {start}.skin");
    };
    let raw_wearables = |start: &str| -> Vec<u32> {
        let mut cur = start;
        for _ in 0..64 {
            let Some(node) = raw_defs.get(cur) else {
                return Vec::new();
            };
            let mut ids = Vec::new();
            for (k, v) in node.children() {
                if k.eq_ignore_ascii_case("wearable") {
                    let trimmed = v.as_str().expect("string wearable").trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let id: u32 = trimmed
                        .parse()
                        .unwrap_or_else(|e| panic!("bad wearable={trimmed:?} on {start}: {e}"));
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            if !ids.is_empty() {
                return ids;
            }
            let Some(parent) = node
                .nonempty("BaseClass")
                .filter(|p| raw_defs.contains_key(p))
                .or_else(|| node.nonempty("include_keys_from"))
            else {
                return Vec::new();
            };
            if parent == cur {
                return Vec::new();
            }
            cur = parent;
        }
        panic!("inheritance cycle on {start}.wearable");
    };
    let raw_scale = |start: &str| -> Scale {
        let text = inherit_str(start, "ModelScale").unwrap_or("1").trim();
        let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
        let n: u128 = format!("{whole}{frac}")
            .parse()
            .unwrap_or_else(|e| panic!("bad ModelScale={text:?} on {start}: {e}"));
        let d = 10_u128.pow(frac.len() as u32);
        let q16 = i32::try_from(((n << 16) + d / 2) / d).expect("scale fits i32");
        let base_class = raw_defs
            .get(start)
            .and_then(|node| node.nonempty("BaseClass"));
        let is_hero_class = base_class
            .and_then(|c| c.split_once("_dota_"))
            .is_some_and(|(_, suffix)| HERO_CLASSES.contains(&suffix));
        let final_q16 = if is_hero_class {
            i32::try_from((i64::from(q16) * 112 + 50) / 100).expect("hero scale fits i32")
        } else {
            q16
        };
        Scale::from_q16(final_q16).expect("valid scale")
    };

    // Independently parse `scripts/items/items_game.txt` to classify each declared wearable ID:
    // loadout-only items (`spawn_in_loadout_only = 1`), cross-owner inherited BaseClass wearables
    // (`used_by_heroes` names another unit), and active in-match wearables (which MUST equip and
    // carry every declared non-loadout `particle_create` ambient FX in the cooked Appearance).
    struct ItemInfo {
        used_by: Vec<String>,
        loadout_only: bool,
        ambient_particles: Vec<String>,
        loadout_particles: Vec<String>,
    }
    let items_bytes = install
        .read("scripts/items/items_game.txt")
        .expect("read items_game.txt");
    let items_text = std::str::from_utf8(&items_bytes)
        .expect("items_game.txt utf8")
        .trim_start_matches('\u{feff}');
    let items_doc = heatel::keyvalues::parse_ordered(items_text).expect("parse items_game.txt");
    let mut item_info: BTreeMap<u32, ItemInfo> = BTreeMap::new();
    for (key, node) in items_doc
        .get("items_game")
        .expect("items_game root")
        .children_of("items")
    {
        let Ok(id) = key.parse::<u32>() else {
            continue;
        };
        let used_by: Vec<String> = node
            .children_of("used_by_heroes")
            .iter()
            .filter(|(_, enabled)| enabled.as_str() != Some("0"))
            .map(|(hero, _)| hero.clone())
            .collect();
        let mut saw_any_mod = false;
        let mut all_loadout_only = true;
        let mut ambient_particles = Vec::new();
        let mut loadout_particles = Vec::new();
        if let Some(visuals) = node.get("visuals") {
            for (_, mod_node) in visuals.children() {
                if mod_node.block().is_none() {
                    continue;
                }
                saw_any_mod = true;
                let is_loadout = matches!(mod_node.trimmed("spawn_in_loadout_only"), Some("1"))
                    || matches!(
                        mod_node.trimmed("spawn_in_alternate_loadout_only"),
                        Some("1")
                    );
                if !is_loadout {
                    all_loadout_only = false;
                }
                if mod_node.trimmed("type") == Some("particle_create")
                    && mod_node.trimmed("fake_particle_system") != Some("1")
                    && let Some(fx) = mod_node.trimmed("modifier")
                    && fx.ends_with(".vpcf")
                {
                    if is_loadout {
                        loadout_particles.push(fx.to_ascii_lowercase());
                    } else {
                        ambient_particles.push(fx.to_ascii_lowercase());
                    }
                }
            }
        }
        let has_model = node.trimmed("model_player").is_some();
        let loadout_only = !has_model && saw_any_mod && all_loadout_only;
        item_info.insert(
            id,
            ItemInfo {
                used_by,
                loadout_only,
                ambient_particles,
                loadout_particles,
            },
        );
    }
    let owner_matches = |unit_name: &str, owner: &str| {
        if unit_name == owner {
            return true;
        }
        let Some(rest) = unit_name.strip_prefix(owner) else {
            return false;
        };
        let digits = rest.trim_start_matches('_');
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    };

    // Cook a fast pack containing all non-hero units with zero heroes/world/HUD/audio overhead.
    let mut opts = gemdota2_cooker::CookOptions::for_map(
        super::dota_dir(),
        gemdota2_cooker::MapChoice::Dota,
        gemdota2_cooker::HeroSelection::List(Vec::new()),
    );
    opts.include_all_units = true;
    opts.include_world = false;
    opts.include_hud = false;
    opts.include_particles = false;
    opts.include_audio = false;
    opts.skip_mips = 2;

    let report = gemdota2_cooker::cook_pack(&opts).expect("cook all-units pack");
    let cooked = report.cooked.complete().expect("complete cooked pack");
    let pack = Pack::open_manifest(
        &cooked.manifest,
        Some(cooked.root_b3),
        Some(cooked.identity),
    )
    .expect("open all-units pack");

    let appearances_by_name: BTreeMap<&str, gemdota2_assets::Link<gemdota2_assets::Appearance>> =
        report
            .boot_descriptor
            .appearances
            .iter()
            .map(|b| (b.name.as_str(), b.appearance))
            .collect();
    let meta_by_name: BTreeMap<&str, &gemdota2_assets::UnitCombatMeta> = report
        .match_descriptor
        .unit_combat_meta
        .iter()
        .map(|m| (m.name.as_str(), m))
        .collect();

    let mut assets = Assets::new(&pack, Epoch::new(1));
    let mut published = BTreeSet::new();
    let mut checked_models = 0usize;
    let mut checked_wearable_units = 0usize;
    let mut active_wearable_units = 0usize;
    let mut loadout_only_skipped = 0usize;
    let mut loadout_particles_checked = 0usize;
    let mut cross_owner_skipped = 0usize;
    let mut checked_hbo = 0usize;
    let mut checked_ring = 0usize;
    let mut missing_wearables = Vec::new();
    let mut scale_mismatches = Vec::new();
    let mut skin_mismatches = Vec::new();
    let mut meta_mismatches = Vec::new();

    for &name in &raw_unit_names {
        let expected_hbo = raw_length(name, "HealthBarOffset");
        let expected_ring = raw_length(name, "RingRadius");
        let expected_scale = raw_scale(name);
        let expected_skin = raw_skin(name);
        let expected_wearables = raw_wearables(name);
        let expected_model = inherit_str(name, "Model").filter(|s| !s.is_empty());

        // 1. HealthBarOffset and RingRadius must reach `unit_combat_meta` verbatim whenever declared.
        if expected_hbo.is_some() || expected_ring.is_some() {
            let Some(meta) = meta_by_name.get(name) else {
                meta_mismatches.push(format!("{name}: missing UnitCombatMeta entry"));
                continue;
            };
            if meta.health_bar_offset != expected_hbo {
                meta_mismatches.push(format!(
                    "{name}: HealthBarOffset cooked={:?} expected={:?}",
                    meta.health_bar_offset, expected_hbo
                ));
            }
            if meta.ring_radius != expected_ring {
                meta_mismatches.push(format!(
                    "{name}: RingRadius cooked={:?} expected={:?}",
                    meta.ring_radius, expected_ring
                ));
            }
            if expected_hbo.is_some() {
                checked_hbo += 1;
            }
            if expected_ring.is_some() {
                checked_ring += 1;
            }
        }

        // 2. Every unit with an installed model must have a cooked Appearance matching scale,
        //    skin, and declared `wearable` item IDs.
        let Some(model_path) = expected_model else {
            continue;
        };
        if !install.contains_resource(model_path) {
            continue;
        }
        checked_models += 1;
        let Some(&app_link) = appearances_by_name.get(name) else {
            missing_wearables.push(format!(
                "{name}: missing cooked Appearance for {model_path}"
            ));
            continue;
        };
        let key = pack
            .key(app_link)
            .unwrap_or_else(|| panic!("{name}: Appearance link missing from pack"));
        let req = pack
            .request(key, assets.epoch())
            .unwrap_or_else(|| panic!("{name}: Appearance request missing"));
        if published.insert(req.ordinal()) {
            let decoded = pack
                .decode(req, &cooked.bundles[req.ordinal()].bytes)
                .expect("decode unit appearance bundle");
            assets.publish(decoded).expect("publish unit appearance");
        }
        let AssetState::Ready(app) = assets.get(key) else {
            panic!("{name}: Appearance not ready after publishing bundle");
        };

        // Check `ModelScale` (unless an equipped item explicitly overrides `hero_scale`).
        let overrides_scale = app.changes.iter().any(|c| c.kind == "hero_scale");
        if !overrides_scale && app.scale != expected_scale {
            scale_mismatches.push(format!(
                "{name}: scale cooked={} expected={}",
                app.scale.q16(),
                expected_scale.q16()
            ));
        }

        // Check `skin` (unless an equipped item explicitly overrides `model_skin`).
        let overrides_skin = app.changes.iter().any(|c| c.kind == "model_skin");
        if !overrides_skin && app.base.skin != expected_skin {
            skin_mismatches.push(format!(
                "{name}: skin cooked={} expected={}",
                app.base.skin, expected_skin
            ));
        }

        // Check every declared `wearable` item ID from `npc_units.txt`.
        if !expected_wearables.is_empty() {
            checked_wearable_units += 1;
            let equipped_ids: BTreeSet<u32> =
                app.equipment.iter().map(|eq| eq.selection.id()).collect();
            let cooked_fx: BTreeSet<String> = app
                .worn_effects
                .iter()
                .map(|e| e.system.path.to_ascii_lowercase())
                .collect();
            let mut unit_had_active = false;
            for &wearable_id in &expected_wearables {
                let Some(info) = item_info.get(&wearable_id) else {
                    missing_wearables.push(format!(
                        "{name}: declared wearable {wearable_id} not found in items_game.txt"
                    ));
                    continue;
                };
                if info.loadout_only {
                    loadout_only_skipped += 1;
                    for fx in &info.loadout_particles {
                        loadout_particles_checked += 1;
                        assert!(
                            !cooked_fx.contains(fx),
                            "{name}: loadout-only wearable {wearable_id} particle `{fx}` leaked into match worn_effects"
                        );
                    }
                    continue;
                }
                let matches_owner =
                    info.used_by.is_empty() || info.used_by.iter().any(|o| owner_matches(name, o));
                if !matches_owner {
                    cross_owner_skipped += 1;
                    assert!(
                        !equipped_ids.contains(&wearable_id),
                        "{name}: cross-owner wearable {wearable_id} ({:?}) should not equip",
                        info.used_by
                    );
                    continue;
                }
                unit_had_active = true;
                if !equipped_ids.contains(&wearable_id) {
                    missing_wearables.push(format!(
                        "{name}: declared wearable {wearable_id} missing from cooked equipment ({equipped_ids:?})"
                    ));
                }
                for fx in &info.ambient_particles {
                    if install.contains_resource(fx) && !cooked_fx.contains(fx) {
                        missing_wearables.push(format!(
                            "{name}: wearable {wearable_id} ambient FX `{fx}` missing from cooked worn_effects ({cooked_fx:?})"
                        ));
                    }
                }
            }
            if unit_had_active {
                active_wearable_units += 1;
            }
        }
    }

    println!(
        "units_wear_what_they_declare: total_units={}, cooked_models={}, \
         wearable_units={} (active={}, loadout_only_skipped={}, cross_owner_skipped={}), \
         hbo={}, ring={}",
        raw_unit_names.len(),
        checked_models,
        checked_wearable_units,
        active_wearable_units,
        loadout_only_skipped,
        cross_owner_skipped,
        checked_hbo,
        checked_ring,
    );
    assert!(
        meta_mismatches.is_empty(),
        "unit_combat_meta mismatches ({}):\n{}",
        meta_mismatches.len(),
        meta_mismatches.join("\n")
    );
    assert!(
        scale_mismatches.is_empty(),
        "ModelScale mismatches ({}):\n{}",
        scale_mismatches.len(),
        scale_mismatches.join("\n")
    );
    assert!(
        skin_mismatches.is_empty(),
        "skin mismatches ({}):\n{}",
        skin_mismatches.len(),
        skin_mismatches.join("\n")
    );
    assert!(
        missing_wearables.is_empty(),
        "declared unit wearables dropped ({}):\n{}",
        missing_wearables.len(),
        missing_wearables.join("\n")
    );
    assert_eq!(
        checked_hbo, 318,
        "expected all 318 positive HealthBarOffset declarations verified against raw npc_units.txt"
    );
    assert_eq!(
        checked_ring, 359,
        "expected all 359 positive RingRadius declarations verified against raw npc_units.txt"
    );
    assert_eq!(
        checked_models, 358,
        "expected 358 cooked non-hero unit models"
    );
    assert_eq!(
        checked_wearable_units, 49,
        "expected all 49 wearable-declaring non-hero units accounted for"
    );
    assert_eq!(
        active_wearable_units, 26,
        "expected all 26 active in-match wearable units verified"
    );
    assert_eq!(
        loadout_only_skipped, 15,
        "expected all 15 loadout-only unit wearables verified excluded"
    );
    assert!(
        loadout_particles_checked > 0,
        "expected non-vacuous loadout-only particle leak check"
    );
    assert_eq!(
        cross_owner_skipped, 8,
        "expected all 8 cross-owner inherited wearables verified excluded"
    );
}
