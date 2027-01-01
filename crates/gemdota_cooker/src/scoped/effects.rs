//! Step 5: ability/world/ping/attack particle systems and model combat geometry.
use super::{
    CookOptions, CookOutput, heroes::CookedHeroes, normalize_asset_path, units::CookedUnits,
};
use crate::{Catalog, Error, Install, Plan, Result, cues, install::compiled, parallel::in_order};
use dotaoss_proto::AbilityId;
use gemdota_anim::SequenceGraph;
use gemdota_assets::{
    NamedParticle, ParticleBinding, PingLook, UnitCombatMeta,
    constants::{
        ATTACK_ACTIVITY, SECOND_ATTACK_ACTIVITY, SELECTION_PARTICLE_PATHS, WORLD_PARTICLE_PATHS,
    },
    texture::Class,
};
use heatel::{Resource, kv3::Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct CookedEffects {
    pub(super) ability_particles: Vec<ParticleBinding>,
    pub(super) selection_particles: Vec<NamedParticle>,
    pub(super) pings: Vec<PingLook>,
    pub(super) cooked_models: BTreeMap<String, String>,
    pub(super) unit_combat_meta: Vec<UnitCombatMeta>,
    pub(super) particle_count: usize,
}

pub(super) fn cook_effects(
    options: &CookOptions,
    install: &Install,
    catalog: &Catalog,
    heroes: &CookedHeroes,
    units: &CookedUnits,
    out: &mut CookOutput<'_>,
) -> Result<CookedEffects> {
    let plan = &mut *out.plan;
    let roots = &mut *out.roots;
    let mut ability_particles: Vec<ParticleBinding> = Vec::new();
    let mut particle_count = 0usize;
    let mut selection_particles: Vec<NamedParticle> = Vec::new();
    let mut pings = Vec::new();

    if options.include_particles {
        let mut owners: BTreeMap<&str, u16> = BTreeMap::new();
        for (hero, kit) in &heroes.hero_abilities {
            let hero = heroes.hero_name_to_id.get(hero).copied();
            let kit = kit.iter().map(String::as_str);
            owners.extend(kit.filter_map(|ability| Some((ability, hero?))));
        }
        let mut creeps: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for neutral in &dotaoss_core::NEUTRALS {
            for ability in neutral.abilities {
                let creeps = creeps.entry(ability.entry().def.key).or_default();
                creeps.push(neutral.unit);
            }
        }
        ability_particles = cook_effect_cues(
            install,
            &heroes.abilities,
            &catalog.worn,
            &units.wearable_unit_effects,
            plan,
        )?;
        particle_count += ability_particles.len();
        for binding in &ability_particles {
            let (of, set) = (binding.ability.as_str(), binding.set.id());
            let creeps = creeps.get(of).into_iter().flatten();
            let creeps = creeps.filter(|unit| roots.unit_groups.contains_key(**unit));
            let creeps: Vec<&&str> = creeps.collect();
            let hero = owners.get(of);
            if let Some(entry) = hero.and_then(|hero| roots.heroes.get_mut(hero)) {
                entry.roots.insert(set);
            } else if dotaoss_core::item_by_key(of).is_some() {
                roots.items.entry(of.to_owned()).or_default().insert(set);
            } else if creeps.is_empty() {
                let key = if of.is_empty() {
                    binding.path.clone()
                } else {
                    format!("{of}/{}", binding.path)
                };
                roots.insert_match_core(key, set);
            } else {
                for unit in creeps {
                    roots.own(None, unit, set);
                }
            }
        }
        pings = crate::pings::looks(install)?;
        let shown = SELECTION_PARTICLE_PATHS.into_iter();
        let shown = shown.chain(WORLD_PARTICLE_PATHS);
        let marks: BTreeSet<&str> = pings.iter().map(|ping| &*ping.system).collect();
        for raw_path in shown.chain(marks) {
            let norm = normalize_asset_path(raw_path);
            if install.contains_resource(&norm) {
                let set = plan.distant_particle(&norm, Class::Hero)?;
                roots.insert_match_core(norm.clone(), set.id());
                selection_particles.push(NamedParticle {
                    path: compiled(&norm),
                    set,
                });
                particle_count += 1;
            }
        }
    }

    let cooked_models: BTreeMap<String, String> = catalog
        .iter()
        .filter(|template| heroes.cooked_appearances.contains(&template.name))
        .filter_map(|template| Some((template.name.clone(), template.model.clone()?)))
        .collect();
    let distinct_models: BTreeSet<String> = cooked_models
        .values()
        .map(|model| normalize_asset_path(model))
        .collect();
    let distinct_models: Vec<String> = distinct_models.into_iter().collect();
    let model_facts = in_order(distinct_models, |model| {
        let facts = ModelFacts {
            geometry: extract_model_combat_geom(install, &model)?,
            attack_particles: if options.include_particles {
                attack_animation_particles(install, &model)?
            } else {
                BTreeSet::new()
            },
        };
        Ok((model, facts))
    })?;
    let model_facts: BTreeMap<String, ModelFacts> = model_facts.into_iter().collect();
    let orb_projectiles: BTreeMap<String, String> = cues::rows()?
        .into_iter()
        .filter(|row| row.cue.on == gemdota_assets::Trigger::Orb)
        .map(|row| (row.cue.subject, row.system))
        .collect();
    let mut unit_combat_meta: Vec<UnitCombatMeta> = Vec::new();
    for template in catalog.iter() {
        let facts = cooked_models
            .get(&template.name)
            .and_then(|model| model_facts.get(&normalize_asset_path(model)));
        if options.include_particles && heroes.cooked_appearances.contains(&template.name) {
            let mut particles = facts
                .map(|facts| facts.attack_particles.clone())
                .unwrap_or_default();
            particles.extend(template.windup_particles.iter().cloned());
            for path in particles {
                let path = normalize_asset_path(&path);
                if install.contains_resource(&path) {
                    let set = plan.distant_particle(&path, Class::Hero)?;
                    let hero = heroes.hero_name_to_id.get(&template.name).copied();
                    roots.own(hero, &template.name, set.id());
                    particle_count += 1;
                }
            }
        }
        let mut projectile_path = None;
        let mut projectile_set = None;
        let innate_orb = template.hero.is_none().then(|| {
            template
                .innate_abilities
                .iter()
                .find_map(|ab| orb_projectiles.get(ab).map(String::as_str))
        });
        let raw_proj = innate_orb
            .flatten()
            .or(template.projectile_model.as_deref());
        if options.include_particles
            && heroes.cooked_appearances.contains(&template.name)
            && let Some(raw_proj) = raw_proj
        {
            let norm = normalize_asset_path(raw_proj);
            if install.contains_resource(&norm) {
                let link = plan.distant_particle(&norm, Class::Hero)?;
                let hero = heroes.hero_name_to_id.get(&template.name).copied();
                roots.own(hero, &template.name, link.id());
                projectile_path = Some(compiled(&norm));
                projectile_set = Some(link);
                particle_count += 1;
            }
        }
        let geom = facts.map(|facts| facts.geometry).unwrap_or_default();
        const INV_Q16: f64 = 1.0 / 65536.0;
        let scale_f = crate::math::fmul(f64::from(template.scale.q16()), INV_Q16);
        let scaled_i16 = |opt: Option<f32>| -> Option<i16> {
            let v = libm::round(crate::math::fmul(f64::from(opt?), scale_f));
            (v.is_finite() && v >= 1.0 && v <= f64::from(i16::MAX)).then_some(v as i16)
        };
        let attack_attach_z = scaled_i16(geom.attack_attach_z);
        let hitloc_z = scaled_i16(geom.hitloc_z);
        let bounds_height = scaled_i16(geom.bounds_height);
        let bounds_radius = scaled_i16(geom.bounds_radius);
        let model_diagonal = geom.diagonal.map(|diagonal| diagonal.round() as i16);
        if template.health_bar_offset.is_some()
            || template.ring_radius.is_some()
            || template.minimap_icon.is_some()
            || template.level.is_some()
            || template.considered_hero
            || template.selection_group.is_some()
            || template.stays_out_of_selection
            || attack_attach_z.is_some()
            || hitloc_z.is_some()
            || bounds_height.is_some()
            || bounds_radius.is_some()
            || template.projectile_collision_size.is_some()
            || !template.windup_particles.is_empty()
            || !template.objective_poses.is_empty()
            || projectile_set.is_some()
        {
            unit_combat_meta.push(UnitCombatMeta {
                name: template.name.clone(),
                health_bar_offset: template.health_bar_offset,
                ring_radius: template.ring_radius,
                minimap_icon: template.minimap_icon.clone(),
                minimap_icon_size: template.minimap_icon_size,
                level: template.level,
                considered_hero: template.considered_hero,
                has_inventory: template.has_inventory,
                selection_group: template.selection_group.clone(),
                stays_out_of_selection: template.stays_out_of_selection,
                attack_attach_z,
                hitloc_z,
                bounds_height,
                bounds_radius,
                model_diagonal,
                projectile_collision_size: template.projectile_collision_size,
                windup_particles: template.windup_particles.clone(),
                objective_poses: template.objective_poses.clone(),
                projectile_path,
                projectile_set,
            });
        }
    }
    unit_combat_meta.sort_by(|a, b| a.name.cmp(&b.name));
    unit_combat_meta.dedup_by(|a, b| a.name == b.name);

    Ok(CookedEffects {
        ability_particles,
        selection_particles,
        pings,
        cooked_models,
        unit_combat_meta,
        particle_count,
    })
}

/// Cooks the systems that `abilities`, items and modifiers start and those that units of the map
/// have `worn` by name, as far as the install has them.
fn cook_effect_cues(
    install: &Install,
    abilities: &BTreeSet<String>,
    worn: &BTreeSet<(String, String)>,
    wearable_unit_effects: &BTreeSet<(String, String)>,
    plan: &mut Plan,
) -> Result<Vec<ParticleBinding>> {
    let mut bindings = Vec::new();
    let table_rows = cues::rows()?;
    cues::check_no_wearable_duplicates(&table_rows, wearable_unit_effects)?;
    let worn = worn
        .iter()
        .map(|(unit, system)| cues::worn_by_unit(unit, system));
    let wanted: Vec<cues::Row> = table_rows
        .into_iter()
        .chain(worn)
        .filter(|row| {
            let everybodys = AbilityId::from_key(&row.ability).is_none();
            (everybodys || abilities.contains(&row.ability))
                && install.contains_resource(&row.system)
        })
        .collect();
    crate::parallel::in_order(&wanted, |row| {
        crate::particle::check_velocity(install, &row.system, &row.cue)?;
        crate::particle::check_path_points(install, &row.system, &row.cue)
    })?;
    for cues::Row {
        ability,
        system,
        cue,
    } in wanted
    {
        bindings.push(ParticleBinding {
            ability,
            path: compiled(&system),
            set: plan.distant_particle(&system, Class::Hero)?,
            cue,
        });
    }
    Ok(bindings)
}

/// The particle systems a model's attack animations start.
pub(super) fn attack_animation_particles(
    install: &Install,
    model: &str,
) -> Result<BTreeSet<String>> {
    let graph = install.resource(model, |file| Ok(SequenceGraph::read_lazy(file)?));
    let graph = graph.map_err(|source| Error::Import {
        path: model.to_owned(),
        source: Box::new(source),
    })?;
    Ok([ATTACK_ACTIVITY, SECOND_ATTACK_ACTIVITY]
        .into_iter()
        .filter_map(|name| graph.activity(name))
        .flat_map(|activity| graph.activity_particles(activity))
        .map(str::to_owned)
        .collect())
}

/// What a cook reads from the model of a unit besides the model itself.
struct ModelFacts {
    geometry: ModelCombatGeom,
    /// The particles that its attack animations start.
    attack_particles: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ModelCombatGeom {
    attack_attach_z: Option<f32>,
    hitloc_z: Option<f32>,
    bounds_height: Option<f32>,
    bounds_radius: Option<f32>,
    diagonal: Option<f32>,
}

fn rig_attachment_z(rig: &heatel::model::ModelRig, name: &str) -> Option<f32> {
    use crate::math::{fadd, fmul, rotate};
    let att = rig
        .attachments
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(name))?;
    let inf = att
        .influences
        .iter()
        .max_by(|a, b| a.weight.total_cmp(&b.weight))?;
    let mut pos = inf.position;
    let mut cursor = inf.bone;
    for _ in 0..rig.bones.len() {
        let Some(idx) = cursor else {
            break;
        };
        let bone = rig.bones.get(idx)?;
        let bs = f64::from(bone.scale);
        let scaled = [
            fmul(f64::from(pos[0]), bs) as f32,
            fmul(f64::from(pos[1]), bs) as f32,
            fmul(f64::from(pos[2]), bs) as f32,
        ];
        let rot = rotate(bone.rotation, scaled);
        pos = [
            fadd(f64::from(rot[0]), f64::from(bone.position[0])) as f32,
            fadd(f64::from(rot[1]), f64::from(bone.position[1])) as f32,
            fadd(f64::from(rot[2]), f64::from(bone.position[2])) as f32,
        ];
        cursor = bone.parent;
    }
    (pos[2].is_finite() && pos[2] > 0.0).then_some(pos[2])
}

pub(super) fn extract_model_combat_geom(
    install: &Install,
    raw_model_path: &str,
) -> Result<ModelCombatGeom> {
    let path = compiled(raw_model_path);
    let bytes = install.read(&path).map_err(|source| Error::Import {
        path: path.clone(),
        source: Box::new(source),
    })?;
    let resource = Resource::parse(&bytes).map_err(|source| Error::Import {
        path: path.clone(),
        source: Box::new(source.into()),
    })?;
    let rig = heatel::model::ModelRig::read(&resource).map_err(|source| Error::Import {
        path: path.clone(),
        source: Box::new(source.into()),
    })?;
    let mut out = ModelCombatGeom {
        attack_attach_z: rig_attachment_z(&rig, "attach_attack1")
            .or_else(|| rig_attachment_z(&rig, "attach_attack2")),
        hitloc_z: rig_attachment_z(&rig, "attach_hitloc"),
        ..ModelCombatGeom::default()
    };
    if let Some([min, max]) =
        heatel::model::Model::hitbox_bounds(&resource).map_err(|source| Error::Import {
            path: path.clone(),
            source: Box::new(source.into()),
        })?
    {
        if max[2].is_finite() && max[2] > 0.0 {
            out.bounds_height = Some(max[2]);
        }
        let rad = min[0]
            .abs()
            .max(max[0].abs())
            .max(min[1].abs())
            .max(max[1].abs());
        if rad.is_finite() && rad > 0.0 {
            out.bounds_radius = Some(rad);
        }
    }
    out.diagonal = model_diagonal(&resource).map_err(|source| Error::Import {
        path,
        source: Box::new(source),
    })?;
    Ok(out)
}

/// How far apart the corners of the box around all the meshes of a model are.
fn model_diagonal(resource: &Resource<'_>) -> Result<Option<f32>> {
    use crate::math::{fadd, fmul, fsub};
    /// No stock model holds a tenth of it beside its vertices.
    const MOST_BYTES: usize = 64 << 20;
    let mut budget = heatel::Budget::with_limit("the boxes of meshes", MOST_BYTES);
    let blocks = resource.kv3_blocks_in(b"MDAT", &mut budget);
    let mut corners: Option<[[f32; 3]; 2]> = None;
    for mesh in blocks {
        let mesh = mesh?;
        let objects = mesh.root.get("m_sceneObjects").and_then(Value::as_array);
        for object in objects.unwrap_or_default() {
            let corner = |key| object.get(key).and_then(Value::f32_array::<3>);
            let (Some(least), Some(most)) = (corner("m_vMinBounds"), corner("m_vMaxBounds")) else {
                return Err(Error::Invalid("scene object missing bounds"));
            };
            let [low, high] = corners.unwrap_or([least, most]);
            corners = Some([
                std::array::from_fn(|axis| low[axis].min(least[axis])),
                std::array::from_fn(|axis| high[axis].max(most[axis])),
            ]);
        }
    }
    let Some([low, high]) = corners else {
        return Ok(None);
    };
    let sides = low.iter().zip(high);
    let squares = sides.map(|(low, high)| fsub(f64::from(high), f64::from(*low)));
    let squares = squares.map(|side| fmul(side, side));
    let diagonal = libm::sqrt(squares.fold(0.0, fadd)) as f32;
    Ok((diagonal.is_finite() && diagonal >= 1.0).then_some(diagonal))
}
