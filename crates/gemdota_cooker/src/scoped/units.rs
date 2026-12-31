//! Step 3: non-hero unit templates, summon attribution, alternate forms, and default portrait.
use super::{
    CookOutput, CookSources, MapChoice,
    heroes::{CookedHeroes, hero_model_subdir},
    normalize_asset_path,
};
use crate::{Install, Plan, Result, install::compiled};
use dotaoss_proto::MapId;
use gemdota_assets::{
    Appearance, AppearanceBinding, BodyPlace, BodyPoint, FormBinding, MapAssets, NamedParticle,
    PlacedUnit, Scale, TemplateId, WornEffect,
    appearance::{Part, Portrait},
    constants::{
        DROPPED_ITEM_BOX_MODEL, DROPPED_ITEM_PARTICLE, DROPPED_NEUTRAL_BOX_MODEL,
        DROPPED_RAPIER_PARTICLE, DROPPED_RECIPE_MODEL, RUNE_WISDOM_PARTICLE,
        WORLD_LOOT_APPEARANCE_PREFIX, WORLD_PROP_APPEARANCES,
    },
    texture::Class,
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
            Some(owner) => {
                owner.roots.insert(link.id());
            }
            None => {
                roots.insert_match_core(format!("form/{}/{}", form.name, form.model), link.id())
            }
        }
        form_bindings.push(FormBinding {
            cause: form.cause,
            name: form.name.to_owned(),
            level: form.level,
            scale: form.scale,
            side: form.side,
            roll: form.roll,
            poses: form.poses,
            outlasts_death: form.outlasts_death,
            shows_own_face: form.portrait.is_some(),
            appearance: link,
        });
    }
    for map in maps {
        let drawn = |unit: &PlacedUnit| heroes.cooked_appearances.contains(&unit.name);
        let leave_out: BTreeSet<String> = map
            .placed_units
            .iter()
            .filter(|unit| drawn(unit))
            .map(|unit| unit.name.clone())
            .collect();
        let world_path = MapChoice::from_map_id(MapId(map.map_id)).world_path();
        plan.leave_out(world_path, leave_out);
    }
    let default_portrait = cosmetics.default_portrait(plan)?;
    if let Some(bg) = default_portrait
        .as_ref()
        .and_then(|p| p.background.as_ref())
    {
        roots.insert_match_core("portrait/default_background", bg.material.id());
    }
    cook_world_props(options, install, heroes, plan, roots)?;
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

/// Cook 3D world-prop appearances (all runes, dropped item boxes & per-item models from
/// `scripts/npc/items.txt`, Lotus Pool skeleton/fallback basin, and Healing Lotus orbs) into
/// on-demand unit buckets (`BucketRole::UnitsExtras`) so `MatchCore` stays slim and props load
/// lazily when their backing world entity appears in a match.
fn cook_world_props(
    options: &super::CookOptions,
    install: &Install,
    heroes: &mut CookedHeroes,
    plan: &mut Plan,
    roots: &mut crate::partition::PartitionRoots,
) -> Result<()> {
    let mut cook_prop = |name: &str, model_path: &str, particle: Option<&str>| -> Result<()> {
        let model_norm = normalize_asset_path(model_path);
        if heroes.appearance_links.contains_key(name) || !install.contains_resource(&model_norm) {
            return Ok(());
        }
        let model = plan.distant_model(&model_norm, Class::World)?;
        let mut worn_effects = Vec::new();
        if options.include_particles
            && let Some(raw_fx) = particle
        {
            let fx_norm = normalize_asset_path(raw_fx);
            if install.contains_resource(&fx_norm) {
                let set = plan.distant_particle(&fx_norm, Class::Hero)?;
                worn_effects.push(WornEffect {
                    system: NamedParticle {
                        path: compiled(&fx_norm),
                        set,
                    },
                    points: vec![BodyPoint {
                        index: 0,
                        place: BodyPlace::Origin,
                        follows: true,
                        offset: [0.0; 3],
                        turn: [0.0, 0.0, 0.0, 1.0],
                    }],
                });
            }
        }
        let appearance = Appearance {
            template: TemplateId::named(name),
            hero: None,
            placement: None,
            scale: Scale::ONE,
            base: Part {
                model,
                skin: 0,
                groups: Vec::new(),
                bone_merge: Vec::new(),
            },
            equipment: Vec::new(),
            changes: Vec::new(),
            worn_effects,
            portrait: None,
            expression: None,
            anim: Default::default(),
        };
        let link = plan.appearance(appearance)?;
        heroes.appearance_links.insert(name.to_owned(), link);
        roots
            .units
            .entry(name.to_owned())
            .or_default()
            .insert(link.id());
        Ok(())
    };

    for &(name, model_path, particle) in WORLD_PROP_APPEARANCES {
        cook_prop(name, model_path, particle)?;
    }

    if install.contains("scripts/npc/items.txt") {
        let bytes = install.read("scripts/npc/items.txt")?;
        let text = String::from_utf8_lossy(&bytes);
        let root = heatel::keyvalues::parse_ordered(&text)?;
        let abilities = root
            .children()
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("DOTAAbilities"))
            .map(|(_, v)| v);
        if let Some(abilities) = abilities {
            for (item_key, entry) in abilities.children() {
                if dotaoss_core::item_by_key(item_key).is_none() {
                    continue;
                }
                let raw_model = entry
                    .nonempty("Model")
                    .map(str::trim)
                    .filter(|s| s.ends_with(".vmdl"))
                    .map(normalize_asset_path)
                    .filter(|s| install.contains_resource(s));
                let raw_effect = entry
                    .nonempty("Effect")
                    .map(str::trim)
                    .filter(|s| s.ends_with(".vpcf"))
                    .map(normalize_asset_path)
                    .filter(|s| install.contains_resource(s))
                    .or_else(|| {
                        (item_key == "item_rapier").then(|| DROPPED_RAPIER_PARTICLE.to_owned())
                    });
                let is_generic_box = raw_model.as_deref().is_none_or(|m| {
                    m == DROPPED_ITEM_BOX_MODEL
                        || m == DROPPED_NEUTRAL_BOX_MODEL
                        || m == DROPPED_RECIPE_MODEL
                });
                if is_generic_box && raw_effect.is_none() {
                    continue;
                }
                let model = raw_model.as_deref().unwrap_or(DROPPED_ITEM_BOX_MODEL);
                let effect = raw_effect.as_deref().unwrap_or(DROPPED_ITEM_PARTICLE);
                let prop_key = format!("{WORLD_LOOT_APPEARANCE_PREFIX}{item_key}");
                cook_prop(&prop_key, model, Some(effect))?;
            }
        }
    }
    // Ready Wisdom Shrines render only the ambient Wisdom particle over the map's shrine unit;
    // cook the particle directly into the shrine's unit bucket without loading an unused model.
    if options.include_particles
        && install.contains_resource(RUNE_WISDOM_PARTICLE)
        && let Some(shrine_key) =
            dotaoss_core::template_key(&dotaoss_core::SHRINE, dotaoss_proto::Team::Neutral)
    {
        let set = plan.distant_particle(RUNE_WISDOM_PARTICLE, Class::Hero)?;
        roots
            .units
            .entry(shrine_key.to_owned())
            .or_default()
            .insert(set.id());
    }
    Ok(())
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
