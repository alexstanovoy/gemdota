//! Unit declarations, with the same template shape for map entities.
use super::{
    Install,
    fields::{Fields, position, wide},
};
use crate::{Error, Result};
use gemdota_assets::{
    Aghanim, AnimBindings, AttackAnimData, CastAnimData, HeroId, HeroScriptMeta, ModifierTier,
    ObjectivePose, Placement, Scale, ScriptUpgrade, TemplateId,
    constants::{CLASS_OBJECTIVE_POSES, CLASS_WINDUP_PARTICLES, HERO_CLASSES},
};
use heatel::{
    Budget,
    keyvalues::{Kv, parse_ordered_in, text},
    kv3::Value,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct UnitTemplate {
    pub id: TemplateId,
    pub name: String,
    pub hero: Option<HeroId>,
    pub model: Option<String>,
    /// Material group index from Dota KV `skin` (defaults to `0`).
    pub skin: u16,
    /// Default wearable item IDs declared via Dota KV `wearable` on non-hero units.
    pub wearables: Vec<u32>,
    pub base_class: Option<String>,
    pub scale: Scale,
    pub loadout_scale: Scale,
    /// How many times as large as usual it gets at the most (`MaxModelScaleMultiplier` KV).
    pub most_scale: Option<Scale>,
    pub placement: Option<Placement>,
    pub anim: AnimBindings,
    pub hero_meta: Option<HeroScriptMeta>,
    /// Positive world-space Z height above ground from Dota KV `HealthBarOffset` (`-1` = auto).
    pub health_bar_offset: Option<i16>,
    /// Selection ring world radius from Dota KV `RingRadius`.
    pub ring_radius: Option<i16>,
    /// Which icon marks it on the minimap, and how many world units that is wide.
    pub minimap_icon: Option<String>,
    pub minimap_icon_size: Option<i16>,
    pub level: Option<i16>,
    /// From Dota KV `ConsideredHero`.
    pub considered_hero: bool,
    pub has_inventory: bool,
    pub selection_group: Option<String>,
    pub stays_out_of_selection: bool,
    /// How near a missile homing on it gets, from Dota KV `ProjectileCollisionSize`.
    pub projectile_collision_size: Option<i16>,
    /// `.vpcf` systems its class starts with every windup.
    pub windup_particles: Vec<String>,
    pub objective_poses: Vec<ObjectivePose>,
    /// The scene its face plays by itself, from Dota KV `IdleExpression`.
    pub idle_expression: Option<String>,
    /// Auto-attack `.vpcf` projectile path from Dota KV `ProjectileModel`.
    pub projectile_model: Option<String>,
    /// Slotted `Ability1..N` keys declared on non-hero unit scripts (`npc_units.txt`).
    pub innate_abilities: Vec<String>,
}

#[derive(Default)]
pub struct Catalog {
    templates: Vec<UnitTemplate>,
    heroes: BTreeMap<HeroId, usize>,
    /// The names of units a map stands on itself, and the effects it has about each.
    pub(super) worn: BTreeSet<(String, String)>,
}

impl Catalog {
    pub fn read(install: &Install) -> Result<Self> {
        let mut budget = Budget::with_limit("template scripts", 128 << 20);
        let mut scripts = load_kv_with_includes(install, "scripts/npc/npc_units.txt", &mut budget)?;
        scripts.extend(load_kv_with_includes(
            install,
            "scripts/npc/npc_heroes.txt",
            &mut budget,
        )?);
        let abilities_doc = if install.contains("scripts/npc/npc_abilities.txt") {
            let bytes = install.read("scripts/npc/npc_abilities.txt")?;
            budget.charge(bytes.len())?;
            Some(parse_ordered_in(text(&bytes)?, &mut budget)?)
        } else {
            None
        };
        let global_abilities = abilities_doc
            .as_ref()
            .and_then(|doc| doc.get("DOTAAbilities"));

        let mut definitions = BTreeMap::new();
        for script in &scripts {
            for group in ["DOTAUnits", "DOTAHeroes"] {
                for (name, entry) in script.children_of(group) {
                    if entry.block().is_some() {
                        definitions.insert(name.as_str(), (group == "DOTAHeroes", entry));
                    }
                }
            }
        }
        let hero_base_key = definitions
            .iter()
            .find_map(|(&k, &(h, _))| (h && k.ends_with("_base")).then_some(k));
        let unit_base_key = definitions
            .iter()
            .find_map(|(&k, &(h, _))| (!h && k.ends_with("_base")).then_some(k));
        let mut catalog = Self::default();
        for (&name, &(is_hero, entry)) in &definitions {
            let hero = if is_hero {
                if !entry.flag("Enabled") {
                    let is_live_unit = dotaoss_proto::UnitTemplateId::from_key(name)
                        .is_some_and(|id| !id.is_retired());
                    if !is_live_unit {
                        continue;
                    }
                    None
                } else {
                    let id = entry
                        .nonempty("HeroID")
                        .and_then(|s| s.parse().ok())
                        .and_then(HeroId::new)
                        .ok_or(Error::Invalid("HeroID"))?;
                    if catalog.heroes.insert(id, catalog.templates.len()).is_some() {
                        return Err(Error::Duplicate);
                    }
                    Some(id)
                }
            } else {
                None
            };
            let model = inherit(&definitions, name, "Model")?
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let skin = inherit_skin(&definitions, name)?;
            let wearables = if is_hero {
                Vec::new()
            } else {
                inherit_wearables(&definitions, name)?
            };
            let model_scale = scale(inherit(&definitions, name, "ModelScale")?.unwrap_or("1"))?;
            let loadout_scale = match inherit(&definitions, name, "LoadoutScale")? {
                Some(raw) => scale(raw)?,
                None => model_scale,
            };
            let most_scale = inherit(&definitions, name, "MaxModelScaleMultiplier")?;
            let most_scale = most_scale.map(self::scale).transpose()?;
            let class = entry.nonempty("BaseClass");
            let counts_as_hero = class_name(class).is_some_and(|name| HERO_CLASSES.contains(&name));
            let scale = if hero.is_some() || counts_as_hero {
                hero_scale(model_scale)?
            } else {
                model_scale
            };
            let anim = extract_anim_bindings(&definitions, name, entry, global_abilities)?;
            let hero_meta =
                hero.map(|id| extract_hero_meta(name, id.value(), entry, global_abilities));
            let base_key = if is_hero {
                hero_base_key
            } else {
                unit_base_key
            };
            let length = |key: &'static str| -> Result<Option<i16>> {
                let own = inherit(&definitions, name, key)?;
                let base = || definitions.get(base_key?)?.1.trimmed(key);
                parse_positive_i16(own.or_else(base), key)
            };
            let team = inherit(&definitions, name, "TeamName")?;
            let projectile_model = inherit(&definitions, name, "ProjectileModel")?
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "0")
                .map(str::to_owned);
            let innate_abilities = if is_hero {
                Vec::new()
            } else {
                let mut slots: Vec<(u8, String)> = entry
                    .children()
                    .iter()
                    .filter_map(|(k, v)| {
                        let slot = k.strip_prefix("Ability")?.parse::<u8>().ok()?;
                        let ab = v.as_str()?.trim();
                        (!ab.is_empty()).then(|| (slot, ab.to_owned()))
                    })
                    .collect();
                slots.sort_unstable_by_key(|(slot, _)| *slot);
                slots.into_iter().map(|(_, ab)| ab).collect()
            };
            catalog.templates.push(UnitTemplate {
                id: TemplateId::named(name),
                name: name.to_owned(),
                hero,
                base_class: entry.nonempty("BaseClass").map(str::to_owned),
                model,
                skin,
                wearables,
                scale,
                loadout_scale,
                most_scale,
                placement: None,
                anim,
                hero_meta,
                health_bar_offset: length("HealthBarOffset")?,
                ring_radius: length("RingRadius")?,
                minimap_icon: inherit(&definitions, name, "MinimapIcon")?
                    .map(str::trim)
                    .filter(|icon| !icon.is_empty())
                    .map(str::to_owned),
                minimap_icon_size: length("MinimapIconSize")?,
                level: length("Level")?,
                considered_hero: length("ConsideredHero")?.is_some(),
                has_inventory: length("HasInventory")?.is_some(),
                selection_group: inherit(&definitions, name, "SelectionGroup")?
                    .map(str::trim)
                    .filter(|group| !group.is_empty())
                    .map(str::to_owned),
                stays_out_of_selection: length("IgnoreAddSummonedToSelection")?.is_some(),
                projectile_collision_size: length("ProjectileCollisionSize")?,
                windup_particles: class_windup_particles(entry.nonempty("BaseClass"), team),
                objective_poses: class_objective_poses(entry.nonempty("BaseClass")),
                idle_expression: inherit(&definitions, name, "IdleExpression")?
                    .map(str::trim)
                    .filter(|scene| !scene.is_empty())
                    .map(str::to_owned),
                projectile_model,
                innate_abilities,
            });
        }
        Ok(catalog)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &UnitTemplate> {
        self.templates.iter()
    }
    pub fn hero(&self, id: HeroId) -> Option<&UnitTemplate> {
        self.heroes.get(&id).map(|&i| &self.templates[i])
    }
    pub fn named(&self, name: &str) -> Option<&UnitTemplate> {
        self.iter().find(|unit| unit.name == name)
    }

    /// Give a unit the model a map stands it with, whatever its definition says, or none.
    pub(super) fn stand(&mut self, name: &str, model: Option<String>) {
        let mut templates = self.templates.iter_mut();
        if let Some(template) = templates.find(|template| template.name == name) {
            template.model = model;
        }
    }

    pub fn add_map(&mut self, install: &Install, world: &str) -> Result<()> {
        let mut additions = Vec::new();
        for (lump, entities) in install.entities(world)?.into_iter().enumerate() {
            for (ordinal, entity) in entities.entities.into_iter().enumerate() {
                let Some(model) = entity.text("model").filter(|s| s.ends_with(".vmdl")) else {
                    continue;
                };
                let name = format!("{world}#{lump}/{ordinal}");
                let vec3 = |key, default| -> Result<_> {
                    let Some(v) = entity.get(key) else {
                        return Ok(default);
                    };
                    v.f32_array::<3>().ok_or(Error::Invalid("entity transform"))
                };
                let [x, y, z] = vec3("origin", [0.; 3])?;
                let [pitch, yaw, roll] = vec3("angles", [0.; 3])?;
                let placement = Placement {
                    class: entity.text("classname").unwrap_or_default().to_owned(),
                    target: entity.text("targetname").unwrap_or_default().to_owned(),
                    origin: [wide(x, 16)?, wide(y, 16)?, wide(z, 16)?],
                    angles: [brads(pitch)?, brads(yaw)?, brads(roll)?],
                    scales: position(vec3("scales", [1.; 3])?)?,
                    skin: entity
                        .text("skin")
                        .map(str::to_owned)
                        .or_else(|| entity.index("skin").map(|s| s.to_string()))
                        .unwrap_or_default(),
                    body: entity.get("body").and_then(Value::as_u64),
                };
                additions.push(UnitTemplate {
                    id: TemplateId::named(&name),
                    name,
                    hero: None,
                    base_class: Some(placement.class.clone()),
                    model: Some(model.to_owned()),
                    skin: 0,
                    wearables: Vec::new(),
                    scale: Scale::ONE,
                    loadout_scale: Scale::ONE,
                    most_scale: None,
                    placement: Some(placement),
                    anim: AnimBindings::default(),
                    hero_meta: None,
                    health_bar_offset: None,
                    ring_radius: None,
                    minimap_icon: None,
                    minimap_icon_size: None,
                    idle_expression: None,
                    level: None,
                    considered_hero: false,
                    has_inventory: false,
                    selection_group: None,
                    stays_out_of_selection: false,
                    projectile_collision_size: None,
                    windup_particles: Vec::new(),
                    objective_poses: Vec::new(),
                    projectile_model: None,
                    innate_abilities: Vec::new(),
                });
            }
        }
        self.templates.extend(additions);
        Ok(())
    }
}

/// What `table` has for `class`, less the prefix with which the names of all classes begin.
fn of_class<T>(table: &'static [(&str, T)], class: Option<&str>) -> Option<&'static T> {
    let class = class_name(class)?;
    let row = table.iter().find(|(name, _)| *name == class);
    row.map(|(_, value)| value)
}

/// A class less the prefix all of them share.
fn class_name(class: Option<&str>) -> Option<&str> {
    Some(class?.split_once("_dota_")?.1)
}

/// What a unit of `class` and `team` starts with every windup because of its class.
fn class_windup_particles(class: Option<&str>, team: Option<&str>) -> Vec<String> {
    let side = usize::from(team == Some("DOTA_TEAM_BADGUYS"));
    let started = of_class(CLASS_WINDUP_PARTICLES, class);
    started
        .map(|sides| sides[side].to_owned())
        .into_iter()
        .collect()
}

/// How a unit of `class` rests in each state, if it is an objective of the map.
fn class_objective_poses(class: Option<&str>) -> Vec<ObjectivePose> {
    let poses = of_class(CLASS_OBJECTIVE_POSES, class).into_iter().flatten();
    poses
        .map(|&(activity, modifier)| ObjectivePose {
            activity: activity.map(str::to_owned),
            modifier: modifier.map(str::to_owned),
        })
        .collect()
}

fn parse_positive_i16(raw: Option<&str>, key: &'static str) -> Result<Option<i16>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let value = raw.parse::<i16>().map_err(|_| Error::Invalid(key))?;
    Ok((value > 0).then_some(value))
}

fn load_kv_with_includes(install: &Install, root: &str, budget: &mut Budget) -> Result<Vec<Kv>> {
    let mut visited = BTreeSet::new();
    let mut order = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        if !visited.insert(path.clone()) || !install.contains(&path) {
            continue;
        }
        if visited.len() > 4096 {
            return Err(Error::Limit("NPC scripts"));
        }
        let bytes = install.read(&path)?;
        budget.charge(bytes.len())?;
        let tree = parse_ordered_in(text(&bytes)?, budget)?;
        let parent_dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        for (_, include) in tree.children().iter().filter(|(k, _)| k == "#base") {
            let inc = include
                .as_str()
                .ok_or(Error::Invalid("NPC script include"))?;
            let child = if parent_dir.is_empty() {
                inc.to_owned()
            } else {
                format!("{parent_dir}/{inc}")
            };
            if !visited.contains(&child) {
                pending.push(child);
            }
        }
        order.push(tree);
    }
    // Included base scripts precede the root so root overrides take precedence in `definitions`.
    order.reverse();
    Ok(order)
}

fn inherit_skin(definitions: &BTreeMap<&str, (bool, &Kv)>, name: &str) -> Result<u16> {
    let mut current = name;
    for _ in 0..64 {
        let Some(&(_, node)) = definitions.get(current) else {
            return Ok(0);
        };
        if let Some((_, value)) = node
            .children()
            .iter()
            .rfind(|(k, _)| k.eq_ignore_ascii_case("skin"))
        {
            let raw = value
                .as_str()
                .map(str::trim)
                .ok_or(Error::Invalid("skin"))?;
            if raw.is_empty() {
                return Ok(0);
            }
            return raw.parse::<u16>().map_err(|_| Error::Invalid("skin"));
        }
        let Some(parent) = node
            .nonempty("BaseClass")
            .filter(|p| definitions.contains_key(p))
            .or_else(|| node.nonempty("include_keys_from"))
        else {
            return Ok(0);
        };
        if parent == current {
            return Ok(0);
        }
        current = parent;
    }
    Err(Error::Invalid("template inheritance"))
}

fn inherit_wearables(definitions: &BTreeMap<&str, (bool, &Kv)>, name: &str) -> Result<Vec<u32>> {
    let mut current = name;
    for _ in 0..64 {
        let Some(&(_, node)) = definitions.get(current) else {
            return Ok(Vec::new());
        };
        let mut ids = Vec::new();
        for (key, value) in node.children() {
            if key.eq_ignore_ascii_case("wearable") {
                let raw = value
                    .as_str()
                    .map(str::trim)
                    .ok_or(Error::Invalid("wearable"))?;
                if raw.is_empty() {
                    continue;
                }
                let id = raw.parse::<u32>().map_err(|_| Error::Invalid("wearable"))?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if !ids.is_empty() {
            return Ok(ids);
        }
        let Some(parent) = node
            .nonempty("BaseClass")
            .filter(|p| definitions.contains_key(p))
            .or_else(|| node.nonempty("include_keys_from"))
        else {
            return Ok(Vec::new());
        };
        if parent == current {
            return Ok(Vec::new());
        }
        current = parent;
    }
    Err(Error::Invalid("template inheritance"))
}

fn inherit<'a>(
    definitions: &BTreeMap<&str, (bool, &'a Kv)>,
    name: &str,
    key: &str,
) -> Result<Option<&'a str>> {
    let mut current = name;
    for _ in 0..64 {
        let Some(&(_, node)) = definitions.get(current) else {
            return Ok(None);
        };
        if let Some(text) = node.trimmed(key) {
            return Ok(Some(text));
        }
        let Some(parent) = node
            .nonempty("BaseClass")
            .filter(|p| definitions.contains_key(p))
            .or_else(|| node.nonempty("include_keys_from"))
        else {
            return Ok(None);
        };
        if parent == current {
            return Ok(None);
        }
        current = parent;
    }
    Err(Error::Invalid("template inheritance"))
}

fn inherit_block<'a>(
    definitions: &BTreeMap<&str, (bool, &'a Kv)>,
    name: &str,
    key: &str,
) -> Result<Option<&'a Kv>> {
    let mut current = name;
    for _ in 0..64 {
        let Some(&(_, node)) = definitions.get(current) else {
            return Ok(None);
        };
        if let Some(block) = node.get(key).filter(|v| v.block().is_some()) {
            return Ok(Some(block));
        }
        let Some(parent) = node
            .nonempty("BaseClass")
            .filter(|p| definitions.contains_key(p))
            .or_else(|| node.nonempty("include_keys_from"))
        else {
            return Ok(None);
        };
        if parent == current {
            return Ok(None);
        }
        current = parent;
    }
    Err(Error::Invalid("template inheritance"))
}

fn parse_millionths(value: &str) -> Option<u32> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if value.is_empty() || value == "." || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole = if whole.is_empty() {
        0
    } else {
        whole.parse::<u32>().ok()?
    };
    let micros = fraction
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(6)
        .fold(0_u32, |n, b| n * 10 + u32::from(b - b'0'));
    let round = u32::from(fraction.as_bytes().get(6).is_some_and(|&b| b >= b'5'));
    whole.checked_mul(1_000_000)?.checked_add(micros + round)
}

fn extract_tiers(
    definitions: &BTreeMap<&str, (bool, &Kv)>,
    name: &str,
    field: &str,
) -> Result<Vec<ModifierTier>> {
    let Some(block) = inherit_block(definitions, name, field)? else {
        return Ok(Vec::new());
    };
    let mut tiers = Vec::new();
    for (tag, val) in block.children() {
        if let Some(min) = val.as_str().and_then(|s| s.trim().parse::<u16>().ok()) {
            tiers.push(ModifierTier {
                threshold_q16: u32::from(min) << 16,
                modifier: tag.clone(),
            });
        }
    }
    tiers.sort_by(|a, b| {
        a.threshold_q16
            .cmp(&b.threshold_q16)
            .then_with(|| a.modifier.cmp(&b.modifier))
    });
    tiers.truncate(32);
    Ok(tiers)
}

fn lookup_kv_ci<'a>(table: &'a Kv, key: &str) -> Option<&'a Kv> {
    table.get(key).or_else(|| {
        table
            .block()?
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, row)| row)
    })
}

fn resolve_cast_anim(global: &Kv, unit: &Kv, key: &str) -> Option<CastAnimData> {
    let local_defs = unit.get("AbilityDefinitions");
    let mut cursor = key;
    let mut rows: [Option<&Kv>; 32] = [None; 32];
    let mut used = 0usize;
    while !cursor.is_empty() && used + 2 <= rows.len() {
        let local = local_defs.and_then(|d| lookup_kv_ci(d, cursor));
        let shared = lookup_kv_ci(global, cursor);
        if local.is_none() && shared.is_none() {
            break;
        }
        if [local, shared]
            .into_iter()
            .flatten()
            .any(|row| rows[..used].iter().flatten().any(|&r| std::ptr::eq(r, row)))
        {
            break;
        }
        rows[used] = local;
        rows[used + 1] = shared;
        used += 2;
        cursor = [local, shared]
            .into_iter()
            .flatten()
            .find_map(|row| {
                ["_base", "BaseClass"]
                    .into_iter()
                    .find_map(|f| row.nonempty(f))
            })
            .unwrap_or_default();
    }
    if used == 0 {
        return None;
    }
    let field = |name: &str| {
        rows[..used]
            .iter()
            .copied()
            .flatten()
            .chain(global.get("ability_base"))
            .find_map(|row| row.get(name)?.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let gesture = match field("AbilityCastGestureSlot") {
        None => None,
        Some("DEFAULT") => Some(0),
        Some("ABSOLUTE") => Some(1),
        Some("ATTACK") => Some(2),
        Some(_) => return None,
    };
    let points_us: Vec<u32> = field("AbilityCastPoint")
        .unwrap_or_default()
        .split_ascii_whitespace()
        .filter_map(parse_millionths)
        .take(32)
        .collect();
    let playback_millionths = field("AnimationPlaybackRate")
        .and_then(parse_millionths)
        .filter(|&v| v > 0)
        .unwrap_or(1_000_000);
    Some(CastAnimData {
        ability: key.to_owned(),
        cast: field("AbilityCastAnimation").map(str::to_owned),
        behavior: field("AbilityBehavior").map(str::to_owned),
        channel: field("AbilityChannelAnimation").map(str::to_owned),
        gesture,
        playback_millionths,
        ignores_model_scale: field("AnimationIgnoresModelScale") == Some("1"),
        points_us,
    })
}

fn extract_anim_bindings(
    definitions: &BTreeMap<&str, (bool, &Kv)>,
    name: &str,
    entry: &Kv,
    global_abilities: Option<&Kv>,
) -> Result<AnimBindings> {
    let point_us = inherit(definitions, name, "AttackAnimationPoint")?.and_then(parse_millionths);
    let range_tiers = extract_tiers(definitions, name, "AttackRangeActivityModifiers")?;
    let speed_tiers = extract_tiers(definitions, name, "AttackSpeedActivityModifiers")?;

    let mut casts = Vec::new();
    if let Some(global) = global_abilities {
        let mut ability_keys = BTreeSet::new();
        for (k, v) in entry.children() {
            if k.strip_prefix("Ability")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                && let Some(ab) = v.as_str().map(str::trim).filter(|s| !s.is_empty())
            {
                ability_keys.insert(ab.to_owned());
            }
        }
        for (ab_name, _) in entry.children_of("AbilityDefinitions") {
            if !ab_name.is_empty() {
                ability_keys.insert(ab_name.clone());
            }
        }
        for ab_key in ability_keys.into_iter().take(256) {
            if let Some(row) = resolve_cast_anim(global, entry, &ab_key) {
                casts.push(row);
            }
        }
    }

    Ok(AnimBindings {
        attack: AttackAnimData {
            point_us,
            range_tiers,
            speed_tiers,
        },
        casts,
    })
}

/// The abilities in the slots of a hero in their order, with the definitions of its own script
/// before those that all heroes share.
fn slotted_abilities<'a>(entry: &'a Kv, shared: Option<&'a Kv>) -> Vec<(&'a str, &'a Kv)> {
    let own = entry.get("AbilityDefinitions");
    let mut slots: Vec<(u8, &str)> = entry
        .children()
        .iter()
        .filter_map(|(key, value)| {
            let slot = key.strip_prefix("Ability")?.parse().ok()?;
            Some((slot, value.as_str()?.trim()))
        })
        .collect();
    slots.sort_unstable();
    slots
        .into_iter()
        .filter_map(|(_, ability)| {
            let definition = own.and_then(|own| own.get(ability));
            let definition = definition.or_else(|| shared?.get(ability))?;
            Some((ability, definition))
        })
        .collect()
}

/// What Aghanim's items do to `ability` by the flags of its definition.
fn script_upgrades(ability: &str, definition: &Kv) -> Vec<ScriptUpgrade> {
    [
        (Aghanim::Scepter, "HasScepterUpgrade", "IsGrantedByScepter"),
        (Aghanim::Shard, "HasShardUpgrade", "IsGrantedByShard"),
    ]
    .into_iter()
    .filter_map(|(aghanim, upgraded, granted)| {
        let granted = definition.flag(granted);
        (granted || definition.flag(upgraded)).then(|| ScriptUpgrade {
            aghanim,
            ability: ability.to_owned(),
            granted,
        })
    })
    .collect()
}

fn extract_hero_meta(
    key: &str,
    dota_id: u16,
    entry: &Kv,
    shared_abilities: Option<&Kv>,
) -> HeroScriptMeta {
    let mut complexity = 0u8;
    let mut role_names = String::new();
    let mut role_levels = String::new();
    let mut similar_dota_ids = Vec::new();
    for (k, v) in entry.children() {
        let Some(val) = v.as_str() else {
            continue;
        };
        if k.eq_ignore_ascii_case("Complexity") {
            complexity = val.trim().parse::<u8>().unwrap_or(0);
        } else if k.eq_ignore_ascii_case("Role") {
            role_names = val.trim().to_owned();
        } else if k.eq_ignore_ascii_case("Rolelevels") {
            role_levels = val.trim().to_owned();
        } else if k.eq_ignore_ascii_case("SimilarHeroes") {
            similar_dota_ids = val
                .split(',')
                .filter_map(|s| s.trim().parse::<u16>().ok())
                .take(32)
                .collect();
        }
    }
    let abilities = slotted_abilities(entry, shared_abilities);
    HeroScriptMeta {
        key: key.to_owned(),
        dota_id,
        complexity,
        role_names,
        role_levels,
        similar_dota_ids,
        upgrades: abilities
            .iter()
            .flat_map(|&(ability, definition)| script_upgrades(ability, definition))
            .collect(),
    }
}

/// How large build 7029 draws a unit of a hero's class, in hundredths of its `ModelScale`: what
/// `GetModelScale` answers for every hero and for no other of the 282 units its scripts spawn but
/// those of [`HERO_CLASSES`].
const HERO_CLASS_SCALE_PERCENT: i64 = 112;

/// How large the game draws a unit of a hero's class whose definition says `scale`.
fn hero_scale(scale: Scale) -> Result<Scale> {
    let hundredths = i64::from(scale.q16()) * HERO_CLASS_SCALE_PERCENT;
    let q16 = i32::try_from((hundredths + 50) / 100);
    q16.ok()
        .and_then(|q16| Scale::from_q16(q16).ok())
        .ok_or(Error::Invalid("ModelScale range"))
}

/// Unit scales are decimal strings. Round exactly once to Q16.16.
pub(super) fn scale(text: &str) -> Result<Scale> {
    let (whole, frac) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    if frac.len() > 12
        || whole.len() > 5
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return Err(Error::Invalid("ModelScale"));
    }
    let n = format!("{whole}{frac}")
        .parse::<u128>()
        .map_err(|_| Error::Invalid("ModelScale"))?;
    let d = 10_u128.pow(frac.len() as u32);
    let q16 =
        i32::try_from(((n << 16) + d / 2) / d).map_err(|_| Error::Invalid("ModelScale range"))?;
    Scale::from_q16(q16).map_err(|_| Error::Invalid("ModelScale range"))
}

pub(super) fn brads(degrees: f32) -> Result<u16> {
    let n = wide(degrees, 32)?;
    let denominator = 360_i64 << 16;
    Ok(((n + n.signum() * (denominator / 2)) / denominator) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_units(src: &str) -> Kv {
        let mut budget = Budget::with_limit("unit test", 1 << 20);
        parse_ordered_in(src, &mut budget).expect("valid KV fixture")
    }

    #[test]
    fn malformed_skin_and_wearable_values_return_parse_errors() {
        let kv = parse_units(
            r#""DOTAUnits" {
                "bad_skin" { "skin" "not_a_number" }
                "neg_skin" { "skin" "-1" }
                "block_skin" { "skin" { "x" "1" } }
                "good_skin" { "skin" "2" }
                "child_skin" { "BaseClass" "good_skin" }
                "bad_wearable" { "wearable" "abc" }
                "block_wearable" { "wearable" { "x" "1" } }
                "parent_wearable" { "wearable" "7555" "wearable" "7555" }
                "child_wearable" { "BaseClass" "parent_wearable" }
            }"#,
        );
        let defs: BTreeMap<&str, (bool, &Kv)> = kv
            .children_of("DOTAUnits")
            .iter()
            .filter_map(|(k, v)| v.block().map(|_| (k.as_str(), (false, v))))
            .collect();

        for name in ["bad_skin", "neg_skin", "block_skin"] {
            let err = inherit_skin(&defs, name).expect_err("malformed skin must fail");
            assert!(matches!(err, Error::Invalid("skin")), "{name}: {err}");
        }
        assert_eq!(inherit_skin(&defs, "good_skin").expect("good skin"), 2);
        assert_eq!(
            inherit_skin(&defs, "child_skin").expect("inherited skin"),
            2
        );
        for name in ["bad_wearable", "block_wearable"] {
            let err = inherit_wearables(&defs, name).expect_err("malformed wearable must fail");
            assert!(matches!(err, Error::Invalid("wearable")), "{name}: {err}");
        }
        assert_eq!(
            inherit_wearables(&defs, "child_wearable").expect("inherited wearable"),
            vec![7555]
        );
    }

    #[test]
    fn malformed_numeric_length_fields_return_parse_errors() {
        assert_eq!(
            parse_positive_i16(Some("240"), "HealthBarOffset").expect("valid positive"),
            Some(240)
        );
        assert_eq!(
            parse_positive_i16(Some("-1"), "HealthBarOffset").expect("auto sentinel"),
            None
        );
        assert_eq!(
            parse_positive_i16(Some("0"), "RingRadius").expect("zero sentinel"),
            None
        );
        assert_eq!(
            parse_positive_i16(None, "RingRadius").expect("absent"),
            None
        );
        for (raw, key) in [
            ("not_a_number", "HealthBarOffset"),
            ("120.5", "RingRadius"),
            ("999999", "RingRadius"),
        ] {
            let err = parse_positive_i16(Some(raw), key).expect_err("malformed length must fail");
            assert!(matches!(err, Error::Invalid(k) if k == key), "{raw}: {err}");
        }
    }
}
