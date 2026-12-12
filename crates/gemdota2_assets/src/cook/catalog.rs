//! Unit declarations, with the same template shape for map entities.
use super::{
    Install,
    fields::{Fields, position, wide},
};
use crate::{Error, HeroId, Placement, Result, Scale, TemplateId};
use heatel::{
    Budget,
    keyvalues::{Kv, parse_ordered_in, text},
    kv3::Value,
};
use std::collections::BTreeMap;

#[derive(Debug)]
pub struct UnitTemplate {
    pub id: TemplateId,
    pub name: String,
    pub hero: Option<HeroId>,
    pub model: Option<String>,
    pub base_class: Option<String>,
    pub scale: Scale,
    pub placement: Option<Placement>,
}

#[derive(Default)]
pub struct Catalog {
    templates: Vec<UnitTemplate>,
    heroes: BTreeMap<HeroId, usize>,
}

impl Catalog {
    pub fn read(install: &Install) -> Result<Self> {
        let mut budget = Budget::with_limit("template scripts", 128 << 20);
        let mut tree = |path: &str| -> Result<Kv> {
            let bytes = install.read(path)?;
            budget.charge(bytes.len())?;
            Ok(parse_ordered_in(text(&bytes)?, &mut budget)?)
        };
        let heroes = tree("scripts/npc/npc_heroes.txt")?;
        let mut scripts = vec![tree("scripts/npc/npc_units.txt")?];
        for (_, include) in heroes.children().iter().filter(|(key, _)| key == "#base") {
            let path = include
                .as_str()
                .ok_or(Error::Invalid("hero script include"))?;
            if scripts.len() > 4096 {
                return Err(Error::Limit("hero scripts"));
            }
            scripts.push(tree(&format!("scripts/npc/{path}"))?);
        }
        scripts.push(heroes);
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
        let mut catalog = Self::default();
        for (&name, &(is_hero, entry)) in &definitions {
            let hero = if is_hero {
                if !entry.flag("Enabled") {
                    continue;
                }
                let id = entry
                    .nonempty("HeroID")
                    .and_then(|s| s.parse().ok())
                    .and_then(HeroId::new)
                    .ok_or(Error::Invalid("HeroID"))?;
                if catalog.heroes.insert(id, catalog.templates.len()).is_some() {
                    return Err(Error::Duplicate);
                }
                Some(id)
            } else {
                None
            };
            let model = inherit(&definitions, name, "Model")?
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let scale = scale(inherit(&definitions, name, "ModelScale")?.unwrap_or("1"))?;
            catalog.templates.push(UnitTemplate {
                id: template_id(name),
                name: name.to_owned(),
                hero,
                base_class: entry.nonempty("BaseClass").map(str::to_owned),
                model,
                scale,
                placement: None,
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
                    id: template_id(&name),
                    name,
                    hero: None,
                    base_class: Some(placement.class.clone()),
                    model: Some(model.to_owned()),
                    scale: Scale { q16: 1 << 16 },
                    placement: Some(placement),
                });
            }
        }
        self.templates.extend(additions);
        Ok(())
    }
}

fn template_id(name: &str) -> TemplateId {
    TemplateId {
        digest: *blake3::hash(name.as_bytes())
            .as_bytes()
            .first_chunk()
            .expect("128 bits"),
    }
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
        let Some(parent) = node.nonempty("BaseClass") else {
            return Ok(None);
        };
        if parent == current {
            return Ok(None);
        }
        current = parent;
    }
    Err(Error::Invalid("template inheritance"))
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
    if q16 <= 0 {
        return Err(Error::Invalid("ModelScale range"));
    }
    Ok(Scale { q16 })
}

pub(super) fn brads(degrees: f32) -> Result<u16> {
    let n = wide(degrees, 32)?;
    let denominator = 360_i64 << 16;
    Ok(((n + n.signum() * (denominator / 2)) / denominator) as u16)
}
