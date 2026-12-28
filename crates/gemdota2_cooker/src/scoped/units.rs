//! Step 3: non-hero unit templates, summon attribution, alternate forms, and default portrait.
use super::{
    CookOutput, CookSources, MapChoice,
    heroes::{CookedHeroes, hero_model_subdir},
    normalize_asset_path,
};
use crate::{Install, Result};
use dotaoss_proto::MapId;
use gemdota2_assets::{
    AppearanceBinding, FormBinding, MapAssets, PlacedUnit, appearance::Portrait,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct CookedUnits {
    pub(super) unit_count: usize,
    pub(super) wearable_unit_effects: BTreeSet<(String, String)>,
    pub(super) form_bindings: Vec<FormBinding>,
    pub(super) default_portrait: Option<Portrait>,
    pub(super) appearances: Vec<AppearanceBinding>,
}

pub(super) fn cook_units(
    sources: &CookSources<'_>,
    install: &Install,
    heroes: &mut CookedHeroes,
    maps: &mut [MapAssets],
    out: &mut CookOutput<'_>,
) -> Result<CookedUnits> {
    let CookSources {
        options,
        catalog,
        cosmetics,
    } = *sources;
    let plan = &mut *out.plan;
    let roots = &mut *out.roots;
    let mut unit_count = 0usize;
    let mut wearable_unit_effects: BTreeSet<(String, String)> = BTreeSet::new();
    for template in catalog.iter().filter(|t| t.hero.is_none()) {
        let Some(model_path) = template.model.as_deref() else {
            continue;
        };
        // Data-driven summon attribution BEFORE filtering: any non-core unit owned by a selected
        // hero (by template hero prefix or `models/heroes/<dir>/` / `particles/models/heroes/<dir>/`)
        // is automatically included whenever its hero is selected (for registered match templates)
        // and placed into that hero's bucket so scoped/demo/replay packs never miss hero summons.
        let pre_owner_id = (!roots.unit_groups.contains_key(&template.name))
            .then(|| {
                summon_owner_hero(
                    &template.name,
                    model_path,
                    &heroes.hero_model_dir_to_id,
                    &heroes.hero_slug_to_id,
                )
            })
            .flatten();
        let is_selected_hero_summon = pre_owner_id
            .is_some_and(|owner_id| roots.heroes.contains_key(&owner_id))
            && dotaoss_proto::UnitTemplateId::from_key(&template.name).is_some();
        let wanted = options.include_all_units
            || options.extra_templates.contains(&template.name)
            || is_selected_hero_summon;
        if !wanted {
            continue;
        }
        if !install.contains_resource(model_path)
            || !heroes.cooked_appearances.insert(template.name.clone())
        {
            continue;
        }
        let appearance = cosmetics.assemble(install, template, &[], plan)?;
        for worn in &appearance.worn_effects {
            wearable_unit_effects.insert((template.name.clone(), worn.system.path.clone()));
        }
        let portrait = appearance.portrait.as_ref();
        let effect = portrait.and_then(|portrait| portrait.effect.as_ref());
        let owner_id = pre_owner_id.or_else(|| {
            (!roots.unit_groups.contains_key(&template.name))
                .then(|| {
                    effect
                        .and_then(|e| hero_particle_subdir(&e.path))
                        .and_then(|dir| heroes.hero_model_dir_to_id.get(&dir).copied())
                })
                .flatten()
        });
        let link = plan.appearance(appearance)?;
        heroes.appearance_links.insert(template.name.clone(), link);
        roots
            .units
            .entry(template.name.clone())
            .or_default()
            .insert(link.id());
        if let Some(owner_id) = owner_id
            && let Some(hero_entry) = roots.heroes.get_mut(&owner_id)
        {
            hero_entry.summon_templates.insert(template.name.clone());
        }
        unit_count += 1;
    }
    let mut form_bindings = Vec::new();
    for form in crate::forms::rows()? {
        // What heroes turn into goes with them, and what they make of others with every match.
        let folder = form.hero.map(str::to_owned);
        let owner = match folder.or_else(|| hero_model_subdir(form.model)) {
            Some(dir) => match heroes.hero_model_dir_to_id.get(&dir) {
                Some(owner) => Some(owner),
                None => continue,
            },
            None if roots.heroes.is_empty() => continue,
            None => None,
        };
        if !install.contains_resource(form.model) {
            continue;
        }
        let owner = owner.and_then(|owner| roots.heroes.get_mut(owner));
        let unit = owner.as_ref();
        let unit = unit.and_then(|owner| catalog.named(&owner.template_name));
        let looks = cosmetics.form(install, &form, unit, plan)?;
        let link = plan.appearance(looks)?;
        match owner {
            Some(owner) => owner.roots.insert(link.id()),
            None => roots.match_core.insert(link.id()),
        };
        form_bindings.push(FormBinding {
            cause: form.cause,
            name: form.name.to_owned(),
            level: form.level,
            scale: form.scale,
            lift: form.lift,
            outlasts_death: form.outlasts_death,
            shows_own_face: form.portrait.is_some(),
            appearance: link,
        });
    }
    for map in maps {
        let drawn = |unit: &PlacedUnit| heroes.cooked_appearances.contains(&unit.name);
        map.placed_units.retain(drawn);
        let names = map.placed_units.iter().map(|unit| unit.name.clone());
        let world_path = MapChoice::from_map_id(MapId(map.map_id)).world_path();
        plan.leave_out(world_path, names.collect());
    }
    let default_portrait = cosmetics.default_portrait(plan)?;
    if let Some(bg) = default_portrait
        .as_ref()
        .and_then(|p| p.background.as_ref())
    {
        roots.match_core.insert(bg.material.id());
    }
    let appearances: Vec<AppearanceBinding> = std::mem::take(&mut heroes.appearance_links)
        .into_iter()
        .map(|(name, appearance)| AppearanceBinding { name, appearance })
        .collect();
    Ok(CookedUnits {
        unit_count,
        wearable_unit_effects,
        form_bindings,
        default_portrait,
        appearances,
    })
}

/// Attribute a non-hero unit template to its owning hero by:
/// 1. Explicit hero prefix in the template name (`npc_dota_<hero>_*` or `npc_dota_unit_<hero>_*`),
///    choosing the longest match on an exact or `'_'` boundary across hero slugs and model dirs,
/// 2. The hero directory of its model path (`models/heroes/<dir>/` or `particles/models/heroes/<dir>/`).
fn summon_owner_hero(
    template_name: &str,
    model_path: &str,
    hero_model_dir_to_id: &BTreeMap<String, u16>,
    hero_slug_to_id: &BTreeMap<String, u16>,
) -> Option<u16> {
    let lower = template_name.to_ascii_lowercase();
    let rest = lower
        .split_once("_dota_")
        .map_or(lower.as_str(), |(_, tail)| {
            tail.strip_prefix("unit_").unwrap_or(tail)
        });
    let mut best: Option<(usize, u16)> = None;
    for (key, &hero_id) in hero_slug_to_id.iter().chain(hero_model_dir_to_id.iter()) {
        let matches_prefix = rest == key.as_str()
            || rest
                .strip_prefix(key.as_str())
                .is_some_and(|tail| tail.starts_with('_'));
        if matches_prefix && best.is_none_or(|(len, _)| key.len() > len) {
            best = Some((key.len(), hero_id));
        }
    }
    if let Some((_, hero_id)) = best {
        return Some(hero_id);
    }
    hero_model_subdir(model_path).and_then(|dir| hero_model_dir_to_id.get(&dir).copied())
}

/// The hero whose folder a particle system is in: `hero_<dir>` among those of the heroes.
pub(super) fn hero_particle_subdir(particle_path: &str) -> Option<String> {
    let path = normalize_asset_path(particle_path);
    let mut folders = path.split('/').skip_while(|folder| *folder != "heroes");
    let dir = folders.nth(1)?.strip_prefix("hero_")?;
    (!dir.is_empty()).then(|| dir.to_owned())
}
