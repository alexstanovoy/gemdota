//! Step 2: participating heroes, default cosmetics, hero ability kits, and hero partition roots.
use super::{CookOutput, CookSources, HeroSelection, normalize_asset_path};
use crate::{Catalog, Error, Install, Result, partition::HeroPartitionInput};
use dotaoss_proto::AbilityId;
use gemdota2_assets::{Appearance, Link, Pack};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct CookedHeroes {
    pub(super) selected_heroes: Vec<String>,
    pub(super) ability_ids: BTreeMap<&'static str, AbilityId>,
    pub(super) cooked_appearances: BTreeSet<String>,
    pub(super) appearance_links: BTreeMap<String, Link<Appearance>>,
    pub(super) hero_count: usize,
    pub(super) abilities: BTreeSet<String>,
    pub(super) hero_abilities: BTreeMap<String, BTreeSet<String>>,
    pub(super) hero_name_to_id: BTreeMap<String, u16>,
    pub(super) hero_model_dir_to_id: BTreeMap<String, u16>,
    pub(super) hero_slug_to_id: BTreeMap<String, u16>,
}

pub(super) fn cook_heroes(
    sources: &CookSources<'_>,
    install: &Install,
    out: &mut CookOutput<'_>,
) -> Result<CookedHeroes> {
    let CookSources {
        options,
        catalog,
        cosmetics,
    } = *sources;
    let plan = &mut *out.plan;
    let roots = &mut *out.roots;
    let selected_heroes = resolve_heroes(catalog, &options.heroes)?;
    let ability_ids: BTreeMap<&'static str, AbilityId> = dotaoss_core::ABILITIES
        .iter()
        .filter(|def| !def.retired && !def.key.is_empty())
        .map(|def| (def.key, def.id))
        .collect();
    let mut cooked_appearances = BTreeSet::new();
    let mut appearance_links: BTreeMap<String, Link<Appearance>> = BTreeMap::new();
    let mut hero_count = 0usize;
    let mut abilities = options.extra_abilities.clone();
    let mut hero_abilities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut hero_base_models: BTreeMap<String, String> = BTreeMap::new();
    let mut hero_name_to_id: BTreeMap<String, u16> = BTreeMap::new();
    let mut hero_model_dir_to_id: BTreeMap<String, u16> = BTreeMap::new();
    let mut hero_slug_to_id: BTreeMap<String, u16> = BTreeMap::new();
    let mut fallback_hero_id = 60_000_u16;
    for hero_name in &selected_heroes {
        let Some(template) = catalog.named(hero_name) else {
            continue;
        };
        let Some(model_path) = template.model.as_deref() else {
            continue;
        };
        if !cooked_appearances.insert(template.name.clone()) {
            continue;
        }
        let appearance = cosmetics.assemble(install, template, &[], plan)?;
        let link = plan.appearance(appearance)?;
        appearance_links.insert(template.name.clone(), link);
        hero_base_models.insert(template.name.clone(), model_path.to_owned());
        hero_count += 1;

        let hero_id = dotaoss_core::hero_by_key(&template.name)
            .map(|id| id.0)
            .unwrap_or_else(|| {
                let id = fallback_hero_id;
                fallback_hero_id = fallback_hero_id.saturating_add(1);
                id
            });
        let slug = template
            .name
            .split_once("_hero_")
            .map(|(_, s)| s)
            .unwrap_or(&template.name)
            .to_ascii_lowercase();
        hero_name_to_id.insert(template.name.clone(), hero_id);
        hero_slug_to_id.entry(slug.clone()).or_insert(hero_id);
        if let Some(dir) = hero_model_subdir(model_path) {
            hero_model_dir_to_id.entry(dir).or_insert(hero_id);
        }
        let entry = roots
            .heroes
            .entry(hero_id)
            .or_insert_with(|| HeroPartitionInput {
                hero_id,
                slug,
                template_name: template.name.clone(),
                summon_templates: BTreeSet::new(),
                roots: BTreeSet::new(),
            });
        entry.roots.insert(link.id());

        let per_hero = hero_abilities.entry(hero_name.clone()).or_default();
        collect_hero_abilities(hero_name, per_hero);
        abilities.extend(per_hero.iter().cloned());
    }
    if matches!(options.heroes, HeroSelection::All) {
        for &ab_key in ability_ids.keys() {
            abilities.insert(ab_key.to_owned());
        }
    } else {
        for def in dotaoss_core::ABILITIES {
            if !def.retired
                && def.hidden
                && def.granted_at.is_some()
                && def.duration > 0
                && !def.key.is_empty()
            {
                abilities.insert(def.key.to_owned());
            }
        }
    }
    Ok(CookedHeroes {
        selected_heroes,
        ability_ids,
        cooked_appearances,
        appearance_links,
        hero_count,
        abilities,
        hero_abilities,
        hero_name_to_id,
        hero_model_dir_to_id,
        hero_slug_to_id,
    })
}

pub(super) fn hero_model_subdir(model_path: &str) -> Option<String> {
    let norm = normalize_asset_path(model_path);
    let rest = norm
        .strip_prefix("models/heroes/")
        .or_else(|| norm.strip_prefix("particles/models/heroes/"))?;
    let (dir, _) = rest.split_once('/')?;
    (!dir.is_empty()).then(|| dir.to_owned())
}

fn resolve_heroes(catalog: &Catalog, selection: &HeroSelection) -> Result<Vec<String>> {
    match selection {
        HeroSelection::All => Ok(catalog
            .iter()
            .filter(|t| t.hero.is_some())
            .map(|t| t.name.clone())
            .collect()),
        HeroSelection::List(names) => {
            let mut out = Vec::new();
            let mut seen = BTreeSet::new();
            for raw in names {
                let query = raw.trim().to_ascii_lowercase();
                if query.is_empty() {
                    continue;
                }
                let matched = catalog
                    .iter()
                    .filter(|t| t.hero.is_some())
                    .find(|t| {
                        t.name.eq_ignore_ascii_case(&query)
                            || t.name
                                .to_ascii_lowercase()
                                .ends_with(&format!("_hero_{query}"))
                    })
                    .ok_or(Error::Invalid("unknown hero name"))?;
                if seen.insert(matched.name.clone()) {
                    out.push(matched.name.clone());
                }
            }
            Ok(out)
        }
    }
}

/// Authoritative per-hero ability kit derived once from `dotaoss_core` (`HEROES`, `hero_def`,
/// `hero_data`, `ability_def`) and shared by cook, `roster_audit`, and E2E `roster_sweep`.
pub struct HeroKit {
    pub id: dotaoss_proto::HeroId,
    pub key: &'static str,
    pub visible_abilities: Vec<(AbilityId, &'static str)>,
    pub core_abilities: Vec<&'static str>,
}

/// Build the full authoritative 128-hero ability kit list from `dotaoss_core::HEROES`.
#[must_use]
pub fn all_hero_kits() -> Vec<HeroKit> {
    dotaoss_core::HEROES
        .iter()
        .map(|h| {
            let mut visible = Vec::new();
            let mut seen_visible = BTreeSet::new();
            let mut core = Vec::new();
            let mut seen_core = BTreeSet::new();
            if let Some(def) = dotaoss_core::hero_def(h.id) {
                for &ab_id in def.abilities.iter().chain(&def.innate) {
                    if let Some(ab_def) = dotaoss_core::ability_def(ab_id)
                        && !ab_def.retired
                        && !ab_def.key.is_empty()
                    {
                        if seen_core.insert(ab_def.key) {
                            core.push(ab_def.key);
                        }
                        if (!ab_def.hidden
                            || ab_def.granted_by_scepter
                            || ab_def.granted_by_shard
                            || ab_def.innate)
                            && seen_visible.insert(ab_id)
                        {
                            visible.push((ab_id, ab_def.key));
                        }
                    }
                }
            }
            if let Some(data) = dotaoss_core::hero_data(h.id) {
                for &ab_key in data.abilities.iter().chain(data.script_slots) {
                    if ab_key.is_empty()
                        || ab_key == "generic_hidden"
                        || ab_key.starts_with("special_bonus_")
                    {
                        continue;
                    }
                    if let Some(ab_id) = AbilityId::from_key(ab_key)
                        && let Some(ab_def) = dotaoss_core::ability_def(ab_id)
                        && !ab_def.retired
                    {
                        if seen_core.insert(ab_def.key) {
                            core.push(ab_def.key);
                        }
                        if (!ab_def.hidden
                            || ab_def.granted_by_scepter
                            || ab_def.granted_by_shard
                            || ab_def.innate)
                            && seen_visible.insert(ab_id)
                        {
                            visible.push((ab_id, ab_def.key));
                        }
                    }
                }
            }
            HeroKit {
                id: h.id,
                key: h.key,
                visible_abilities: visible,
                core_abilities: core,
            }
        })
        .collect()
}

/// Count resident `Appearance` entries in a pack index.
pub fn count_appearances(pack: &Pack) -> usize {
    pack.keys::<Appearance>().count()
}

pub(super) fn collect_hero_abilities(hero_name: &str, out: &mut BTreeSet<String>) {
    if let Some(kit) = all_hero_kits().into_iter().find(|k| k.key == hero_name) {
        for key in kit.core_abilities {
            out.insert(key.to_owned());
        }
    }
}
