//! Step 3b: presentation-only metadata from `npc_abilities.txt` and per-hero scripts.
use super::{CookOptions, heroes::CookedHeroes};
use crate::{Error, Install, Result};
use gemdota2_assets::NamedPath;
use heatel::keyvalues::{parse_ordered, text};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct CookedScripts {
    pub(super) ability_texture_names: BTreeMap<String, String>,
    pub(super) innate_ability_keys: BTreeSet<String>,
    pub(super) cook_hero_scripts: Vec<NamedPath>,
}

pub(super) fn cook_scripts(
    options: &CookOptions,
    install: &Install,
    heroes: &mut CookedHeroes,
) -> Result<CookedScripts> {
    let mut ability_texture_names: BTreeMap<String, String> = BTreeMap::new();
    let mut innate_ability_keys: BTreeSet<String> = BTreeSet::new();
    let mut cook_hero_scripts = Vec::new();
    const NPC_ABILITIES_PATH: &str = "scripts/npc/npc_abilities.txt";
    let bytes = install
        .read(NPC_ABILITIES_PATH)
        .map_err(|source| Error::Import {
            path: NPC_ABILITIES_PATH.to_owned(),
            source: Box::new(source),
        })?;
    let raw = text(&bytes).map_err(|source| Error::Import {
        path: NPC_ABILITIES_PATH.to_owned(),
        source: Box::new(source.into()),
    })?;
    let tree = parse_ordered(raw).map_err(|source| Error::Import {
        path: NPC_ABILITIES_PATH.to_owned(),
        source: Box::new(source.into()),
    })?;
    let ab_root = tree.get("DOTAAbilities").ok_or_else(|| Error::Import {
        path: NPC_ABILITIES_PATH.to_owned(),
        source: Box::new(Error::Invalid("missing DOTAAbilities root")),
    })?;
    scan_ability_kv_block(
        ab_root,
        &mut ability_texture_names,
        &mut innate_ability_keys,
    );
    for hero_name in &heroes.selected_heroes {
        let script_path = format!("scripts/npc/heroes/{hero_name}.txt");
        if !install.contains(&script_path) {
            continue;
        }
        let bytes = install.read(&script_path)?;
        let raw = text(&bytes).map_err(|source| Error::Import {
            path: script_path.clone(),
            source: Box::new(source.into()),
        })?;
        let tree = parse_ordered(raw).map_err(|source| Error::Import {
            path: script_path.clone(),
            source: Box::new(source.into()),
        })?;
        if let Some(block) = tree.get("DOTAHeroes").and_then(|v| v.get(hero_name))
            && let Some(ab_defs) = block.get("AbilityDefinitions")
        {
            for (ab_name, _) in ab_defs.children() {
                if heroes.ability_ids.contains_key(ab_name.as_str()) {
                    heroes
                        .hero_abilities
                        .entry(hero_name.clone())
                        .or_default()
                        .insert(ab_name.clone());
                    heroes.abilities.insert(ab_name.clone());
                }
            }
            scan_ability_kv_block(
                ab_defs,
                &mut ability_texture_names,
                &mut innate_ability_keys,
            );
        }
        if options.include_audio {
            cook_hero_scripts.push(NamedPath {
                name: hero_name.clone(),
                path: script_path,
            });
        }
    }
    Ok(CookedScripts {
        ability_texture_names,
        innate_ability_keys,
        cook_hero_scripts,
    })
}

fn scan_ability_kv_block(
    block: &heatel::keyvalues::Kv,
    texture_names: &mut BTreeMap<String, String>,
    innate_keys: &mut BTreeSet<String>,
) {
    for (ab_name, ab_kv) in block.children() {
        if ab_kv.block().is_none() {
            continue;
        }
        if let Some(tex) = ab_kv.nonempty("AbilityTextureName") {
            texture_names.insert(ab_name.clone(), tex.to_owned());
        }
        if ab_kv.flag("Innate")
            || ab_kv
                .trimmed("AbilityBehavior")
                .is_some_and(|b| b.contains("INNATE_UI"))
        {
            innate_keys.insert(ab_name.clone());
        }
    }
}
