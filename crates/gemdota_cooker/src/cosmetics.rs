//! Item selection happens at cook time from the disclosed loadout. Keep the
//! original order, including repeated asset_modifier keys and style predicates.
use std::collections::{BTreeMap, BTreeSet};

use super::{
    Install, Plan, UnitTemplate,
    catalog::scale,
    worn::{AttachTable, Wearer},
};
use crate::{Error, Result};
use gemdota_assets::{
    Appearance, LoadoutPortrait, NamedParticle, Selection, TemplateId, WornEffect,
    appearance::{Background, Choice, Equipment, Field, Light, Part, Portrait, StyleId, Visual},
    texture::Class,
};
use heatel::{
    keyvalues::{Kv, parse_ordered},
    model::ModelRig,
};
use heatel_dota::portraits::{Framing, Portraits};

#[derive(Default)]
pub struct Cosmetics {
    items: BTreeMap<u32, Item>,
    by_hero: BTreeMap<String, Vec<u32>>,
    portraits: Portraits,
    loadout_portraits: Portraits,
    attached: AttachTable,
}

struct Item {
    default: bool,
    slot: String,
    used_by: Vec<String>,
    model: Option<String>,
    /// What it looks like on the other bodies of its hero, by their numbers.
    variants: BTreeMap<u8, String>,
    styles: BTreeMap<StyleId, Style>,
    changes: Vec<Change>,
}

impl Item {
    /// Whether it is nothing but effects that no match shows.
    fn is_of_loadout_alone(&self) -> bool {
        let is_unseen = |change: &Change| change.is_set("spawn_in_loadout_only");
        self.model.is_none() && !self.changes.is_empty() && self.changes.iter().all(is_unseen)
    }
}

struct Style {
    model: Option<String>,
    skin: u16,
    groups: Vec<Choice>,
}

struct Change {
    kind: String,
    asset: String,
    modifier: String,
    style: Option<StyleId>,
    fields: Vec<Field>,
}

impl Change {
    fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.as_str())
    }

    fn is_set(&self, name: &str) -> bool {
        self.field(name) == Some("1")
    }

    /// The system it has going on in a match about a wearer who is in this variant of its body. Some
    /// are only of the page of a hero, and some stand for one that the game starts by itself.
    fn system(&self, variant: u8) -> Option<&str> {
        const ELSEWHERE: [&str; 3] = [
            "spawn_in_loadout_only",
            "spawn_in_alternate_loadout_only",
            "fake_particle_system",
        ];
        let own = self.field("required_model_variant");
        let is_of_match = self.kind == "particle_create"
            && !ELSEWHERE.iter().any(|name| self.is_set(name))
            && own.is_none_or(|own| own.parse() == Ok(variant));
        is_of_match.then_some(self.modifier.as_str())
    }

    fn visual(&self, item: Selection, plan: &mut Plan) -> Result<Visual> {
        let replacement = if self.kind == "additional_wearable" {
            &self.asset
        } else {
            &self.modifier
        };
        let model = replacement
            .ends_with(".vmdl")
            .then(|| {
                if self.kind == "additional_wearable" {
                    plan.static_model(replacement, Class::Hero)
                } else {
                    plan.model(replacement, Class::Hero)
                }
            })
            .transpose()?;
        let particle = replacement
            .ends_with(".vpcf")
            .then(|| plan.distant_particle(replacement, Class::Hero))
            .transpose()?;
        Ok(Visual {
            item,
            kind: self.kind.clone(),
            asset: self.asset.clone(),
            modifier: self.modifier.clone(),
            extra: self.fields.clone(),
            model,
            particle,
        })
    }
}

struct Active<'a> {
    selection: Selection,
    item: &'a Item,
    style: Option<&'a Style>,
}

impl Active<'_> {
    fn model(&self) -> Option<&str> {
        let styled = self.style.and_then(|style| style.model.as_deref());
        styled.or(self.item.model.as_deref())
    }

    fn changes(&self) -> impl Iterator<Item = &Change> {
        self.item
            .changes
            .iter()
            .filter(|m| m.style.is_none_or(|id| id == self.selection.style()))
    }
}

const PORTRAITS_PATH: &str = "scripts/npc/portraits.txt";
const LOADOUT_PORTRAITS_PATH: &str = "scripts/npc/portraits_full_body_loadout.txt";
const LOADOUT_DEFAULT: &str = "default_entity_replacement";

/// An error of one file, by the file's name.
fn refused(path: &'static str) -> impl Fn(Error) -> Error {
    move |source| Error::Import {
        path: path.to_owned(),
        source: Box::new(source),
    }
}

fn read_loadout_portraits(bytes: &[u8]) -> Result<Portraits> {
    let refuse = refused(LOADOUT_PORTRAITS_PATH);
    let table = Portraits::read_block(bytes, "DOTAFullBodyLoadoutPortraitInfo", LOADOUT_DEFAULT)
        .map_err(|source| refuse(source.into()))?;
    let default = table.framings(&[("default", LOADOUT_DEFAULT)]);
    if default.framings.is_empty() {
        return Err(refuse(Error::Invalid("default loadout portrait")));
    }
    Ok(table)
}

impl Cosmetics {
    pub fn read(install: &Install) -> Result<Self> {
        let portraits = Portraits::read(&install.read(PORTRAITS_PATH)?)
            .map_err(|source| refused(PORTRAITS_PATH)(source.into()))?;
        let loadout_bytes = install
            .read(LOADOUT_PORTRAITS_PATH)
            .map_err(refused(LOADOUT_PORTRAITS_PATH))?;
        let mut registry = Self {
            portraits,
            loadout_portraits: read_loadout_portraits(&loadout_bytes)?,
            ..Self::default()
        };
        let bytes = install.read("scripts/items/items_game.txt")?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Invalid("items_game text"))?;
        let tree = parse_ordered(text.trim_start_matches('\u{feff}'))?;
        let game = tree
            .get("items_game")
            .ok_or(Error::Invalid("items_game root"))?;
        registry.attached = AttachTable::read(game)?;
        let prefabs = game.get("prefabs").ok_or(Error::Invalid("item prefabs"))?;
        for (key, item) in game.children_of("items") {
            let heroes = item.children_of("used_by_heroes");
            let id = match key.parse::<u32>() {
                Ok(id) => id,
                Err(_) if heroes.is_empty() => continue,
                Err(_) => return Err(Error::Invalid("item id")),
            };
            let used_by: Vec<String> = heroes
                .iter()
                .filter(|(_, enabled)| enabled.as_str() != Some("0"))
                .map(|(hero, _)| hero.clone())
                .collect();
            let Some(mut item) = read_item(item, prefabs)? else {
                continue;
            };
            for hero in &used_by {
                registry.by_hero.entry(hero.clone()).or_default().push(id);
            }
            item.used_by = used_by;
            if registry.items.insert(id, item).is_some() {
                return Err(Error::Duplicate);
            }
        }
        Ok(registry)
    }

    fn select(&self, name: &str, items: &[Selection]) -> Result<Vec<Active<'_>>> {
        if items.len() > 256 {
            return Err(Error::Limit("equipped items"));
        }
        let allowed = self.by_hero.get(name).map_or(&[][..], Vec::as_slice);
        let mut requested = BTreeMap::new();
        let mut persona = None;
        for &selection in items {
            if !allowed.contains(&selection.id()) {
                return Err(Error::Invalid("item for this hero"));
            }
            let chosen = self.active(selection)?;
            if requested.insert(&chosen.item.slot, selection).is_some() {
                return Err(Error::Invalid("duplicate equipped slot"));
            }
            for change in chosen.changes().filter(|v| v.kind == "persona") {
                persona = Some(
                    change
                        .field("persona")
                        .ok_or(Error::Invalid("persona index"))?
                        .to_owned(),
                );
            }
        }
        let mut result = Vec::new();
        let mut slots = BTreeSet::new();
        for &id in allowed {
            let item = &self.items[&id];
            let slot_persona = item.slot.rsplit_once("_persona_").map(|(_, tag)| tag);
            if item.slot != "persona_selector" && slot_persona != persona.as_deref() {
                continue;
            }
            let selection = if let Some(&selected) = requested.get(&item.slot) {
                if selected.id() != id {
                    continue;
                }
                selected
            } else if item.default {
                Selection::new(id, 0).ok_or(Error::Invalid("default item id"))?
            } else {
                continue;
            };
            if !slots.insert(&item.slot) {
                // The item file gives a unit the effect of another hero's ward by mistake, beside its
                // own. Only the page of a hero would show it. Any other second item is an error.
                if item.default && item.is_of_loadout_alone() {
                    continue;
                }
                return Err(Error::Invalid("two items for a slot"));
            }
            result.push(self.active(selection)?);
        }
        if items
            .iter()
            .any(|s| !result.iter().any(|v| v.selection == *s))
        {
            return Err(Error::Invalid("item for inactive persona"));
        }
        Ok(result)
    }

    fn active(&self, selection: Selection) -> Result<Active<'_>> {
        let item = self
            .items
            .get(&selection.id())
            .ok_or(Error::Invalid("unknown cosmetic"))?;
        let style = item.styles.get(&selection.style());
        if style.is_none() && selection.style() != StyleId::index(0) {
            return Err(Error::Invalid("unknown cosmetic style"));
        }
        Ok(Active {
            selection,
            item,
            style,
        })
    }

    /// Call once per explicitly disclosed form. The same result serves the
    /// world, portrait and hero page. No unit state or event history is read.
    pub fn assemble(
        &self,
        install: &Install,
        unit: &UnitTemplate,
        choices: &[Selection],
        plan: &mut Plan,
    ) -> Result<Appearance> {
        let mut selected = self.select(&unit.name, choices)?;
        if unit.hero.is_none() && choices.is_empty() {
            for &id in &unit.wearables {
                if selected.iter().any(|active| active.selection.id() == id) {
                    continue;
                }
                let Some(item) = self.items.get(&id) else {
                    continue;
                };
                if item.is_of_loadout_alone() {
                    continue;
                }
                let matches_owner = item.used_by.is_empty()
                    || item
                        .used_by
                        .iter()
                        .any(|owner| unit_matches_owner(&unit.name, owner));
                if !matches_owner {
                    continue;
                }
                let selection = Selection::new(id, 0).ok_or(Error::Invalid("default item id"))?;
                selected.push(self.active(selection)?);
            }
        }
        let mut base = unit
            .model
            .as_deref()
            .ok_or(Error::Invalid("template without a model"))?;
        let mut size = unit.scale;
        let mut skin = unit.skin;
        let mut changes = Vec::new();
        let mut models = BTreeMap::new();
        let mut groups: BTreeMap<&str, Vec<Choice>> = BTreeMap::new();
        for active in &selected {
            for change in active.changes() {
                match change.kind.as_str() {
                    "entity_model" if change.asset == unit.name => base = &change.modifier,
                    "hero_scale" if change.asset == unit.name => {
                        if let Some(value) = change.field("ModelScale") {
                            size = scale(value)?;
                        }
                    }
                    "model_skin" => skin = number(change.field("skin").unwrap_or("0"))?,
                    "model" => {
                        models.insert(change.asset.as_str(), change.modifier.as_str());
                    }
                    "bodygroup_visibility" => {
                        groups.entry(&change.asset).or_default().push(Choice {
                            group: change.modifier.clone(),
                            selector: number(
                                change
                                    .field("value")
                                    .ok_or(Error::Invalid("bodygroup value"))?,
                            )?,
                        })
                    }
                    _ => (),
                }
                changes.push(change.visual(active.selection, plan)?);
            }
        }
        let class = if unit.hero.is_some() {
            Class::Hero
        } else {
            Class::World
        };
        let base = models.get(base).copied().unwrap_or(base);
        // Narrow cooked material groups on multi-skin world models to skin 0 plus worn skins.
        if class == Class::World && skin != 0 {
            plan.wear(base, usize::from(skin))?;
        }
        let base_part = Part {
            model: plan.model(base, class)?,
            skin,
            groups: groups.remove(base).unwrap_or_default(),
            bone_merge: Vec::new(),
        };
        let mut equipment = Vec::new();
        let mut worn_effects = Vec::new();
        if !selected.is_empty() {
            let rig = install.resource(base, |resource| Ok(ModelRig::read(resource)?))?;
            let parts = |active: &Active<'_>| {
                let own = active.model().into_iter();
                let more = active.changes().filter(|m| m.kind == "additional_wearable");
                let paths = own.chain(more.map(|m| m.asset.as_str()));
                paths
                    .map(|path| models.get(path).copied().unwrap_or(path).to_owned())
                    .collect()
            };
            worn_effects = self.worn_effects(install, &rig, 0, &selected, parts, plan)?;
            let mut make = |path: &str, style: Option<&Style>| {
                let path = models.get(path).copied().unwrap_or(path);
                let choices = groups.get(path).cloned().unwrap_or_default();
                wearable(install, &rig, path, style, choices, plan)
            };
            for active in &selected {
                let wearable = active
                    .model()
                    .map(|path| make(path, active.style))
                    .transpose()?;
                let additional = active
                    .changes()
                    .filter(|m| m.kind == "additional_wearable")
                    .map(|m| make(&m.asset, None))
                    .collect::<Result<_>>()?;
                equipment.push(Equipment {
                    selection: active.selection,
                    slot: active.item.slot.clone(),
                    wearable,
                    additional,
                });
            }
        }
        let portrait = if !self.portraits.is_empty() {
            self.portrait_for(base, plan)?
        } else {
            None
        };
        Ok(Appearance {
            template: unit.id,
            hero: unit.hero,
            placement: unit.placement.clone(),
            scale: size,
            base: base_part,
            equipment,
            changes,
            worn_effects,
            portrait,
            expression: super::expression::of(install, unit)?,
            anim: unit.anim.clone(),
        })
    }

    /// The looks of a unit that a modifier has turned into this. It wears nothing but what its row
    /// says, and acts as the unit does.
    pub(super) fn form(
        &self,
        install: &Install,
        form: &super::forms::Row,
        unit: Option<&UnitTemplate>,
        plan: &mut Plan,
    ) -> Result<Appearance> {
        let mut portrait = if self.portraits.is_empty() {
            None
        } else {
            let entry = form.portrait.unwrap_or(form.model);
            let portrait = self.portrait_for(entry, plan)?;
            // Whatever a row says of a portrait is said of one that there is.
            if portrait.is_none() && form.tells_of_portrait() {
                return Err(Error::Cue {
                    row: format!("{}: portraits.txt has no {entry}", form.name),
                });
            }
            portrait
        };
        if let Some(portrait) = &mut portrait {
            portrait.pose = form.portrait_pose.map(str::to_owned);
            if let Some(path) = form.portrait_effect {
                portrait.effect = Some(portrait_effect(path, plan)?);
            }
        }
        let (equipment, worn_effects) = match form.items {
            None => Default::default(),
            Some(variant) => self.worn_by_form(install, form, variant, unit, plan)?,
        };
        Ok(Appearance {
            template: TemplateId::named(&format!("{}/{}", form.name, form.level)),
            hero: unit.and_then(|unit| unit.hero),
            placement: None,
            scale: form.scale,
            base: Part {
                model: plan.distant_model(form.model, Class::Hero)?,
                skin: form.skin,
                groups: Vec::new(),
                bone_merge: Vec::new(),
            },
            equipment,
            changes: Vec::new(),
            worn_effects,
            portrait,
            expression: None,
            anim: unit.map(|unit| unit.anim.clone()).unwrap_or_default(),
        })
    }

    /// The default items of a hero as they are on one of its other bodies.
    fn worn_by_form(
        &self,
        install: &Install,
        form: &super::forms::Row,
        variant: u8,
        unit: Option<&UnitTemplate>,
        plan: &mut Plan,
    ) -> Result<(Vec<Equipment>, Vec<WornEffect>)> {
        let rig = install.resource(form.model, |resource| Ok(ModelRig::read(resource)?))?;
        let selected = match unit {
            Some(unit) => self.select(&unit.name, &[])?,
            None => Vec::new(),
        };
        let mut equipment = Vec::new();
        for active in &selected {
            if let Some(path) = active.item.variants.get(&variant) {
                let part = wearable(install, &rig, path, None, Vec::new(), plan)?;
                equipment.push(Equipment {
                    selection: active.selection,
                    slot: active.item.slot.clone(),
                    wearable: Some(part),
                    additional: Vec::new(),
                });
            }
        }
        if equipment.is_empty() {
            return Err(Error::Cue {
                row: format!("{}: no item has a model_player{variant}", form.name),
            });
        }
        let parts = |active: &Active<'_>| {
            let own = active.item.variants.get(&variant);
            own.cloned().into_iter().collect()
        };
        let effects = self.worn_effects(install, &rig, variant, &selected, parts, plan)?;
        Ok((equipment, effects))
    }

    /// What goes on about whoever has `selected` on, whose items are made of `parts`.
    fn worn_effects(
        &self,
        install: &Install,
        rig: &ModelRig,
        variant: u8,
        selected: &[Active<'_>],
        parts: impl Fn(&Active<'_>) -> Vec<String>,
        plan: &mut Plan,
    ) -> Result<Vec<WornEffect>> {
        let mut effects: Vec<WornEffect> = Vec::new();
        for active in selected {
            let systems = active.changes().filter_map(|change| change.system(variant));
            let mut systems = systems
                .filter(|system| install.contains_resource(system))
                .peekable();
            if systems.peek().is_none() {
                continue;
            }
            let worn = parts(active).into_iter();
            let worn = worn.filter(|path| install.contains_resource(path));
            let worn: Vec<_> = worn
                .map(|path| install.resource(&path, |file| Ok(ModelRig::read(file)?)))
                .collect::<Result<_>>()?;
            let wearer = Wearer {
                install,
                table: &self.attached,
                rig,
                worn: &worn,
            };
            for system in systems {
                // Two items may bring the same one.
                if !effects.iter().any(|known| known.system.path == system) {
                    effects.push(wearer.effect(system, plan)?);
                }
            }
        }
        Ok(effects)
    }

    /// Cook the stock `"default"` portrait entry from `scripts/npc/portraits.txt`
    /// as the generic fallback camera/lighting/background for units lacking a custom entry.
    pub fn default_portrait(&self, plan: &mut Plan) -> Result<Option<Portrait>> {
        if self.portraits.is_empty() {
            return Ok(None);
        }
        self.portrait_for("default", plan)
    }

    /// Cook one hero's full-body loadout framing, lighting, pedestal model, and preset rotation
    /// from `scripts/npc/portraits_full_body_loadout.txt` (`DOTAFullBodyLoadoutPortraitInfo`).
    pub fn loadout_portrait_for(
        &self,
        hero_key: &str,
        hero_scale: gemdota_assets::Scale,
        install: &Install,
        plan: &mut Plan,
    ) -> Result<LoadoutPortrait> {
        let missing = |path: &str, field: &'static str| Error::Import {
            path: format!("{LOADOUT_PORTRAITS_PATH}:{hero_key}{path}"),
            source: Box::new(Error::Invalid(field)),
        };
        let table = &self.loadout_portraits;
        let frame = match framing(table, hero_key)? {
            Some(frame) => Some(frame),
            None => framing(table, LOADOUT_DEFAULT)?,
        };
        let mut frame = frame.ok_or_else(|| missing("", "missing loadout entry"))?;
        // The scene has a backdrop of its own.
        frame.background = None;
        // A hero that hovers stands on nothing. The default entry's pedestal is not for it.
        let background_model = match frame.pedestal.as_deref() {
            Some(path) if !install.contains(&super::install::compiled(path)) => {
                return Err(missing(
                    &format!(":{path}"),
                    "missing PortraitBackgroundModel",
                ));
            }
            Some(path) => Some(plan.static_model(path, Class::World)?),
            None => None,
        };
        let hero_rotation = frame
            .rotation
            .ok_or_else(|| missing("", "PortraitHeroRotation"))?;
        let activity = frame.activities.first().cloned();
        let shared = self.portraits.default_activity();
        let activities = [
            activity.ok_or_else(|| missing("", "DefaultActivity"))?,
            shared.unwrap_or_default().to_owned(),
        ];
        Ok(LoadoutPortrait {
            portrait: portrait(frame, activities, plan)?,
            background_model,
            hero_rotation,
            hero_scale,
        })
    }

    fn portrait_for(&self, model: &str, plan: &mut Plan) -> Result<Option<Portrait>> {
        let Some(frame) = framing(&self.portraits, model)? else {
            return Ok(None);
        };
        let effect = frame.effect.clone();
        let mut order = frame.activities.clone().into_iter();
        let activities = [(); 2].map(|()| order.next().unwrap_or_default());
        let mut portrait = portrait(frame, activities, plan)?;
        portrait.effect = effect
            .map(|path| portrait_effect(&path, plan))
            .transpose()?;
        Ok(Some(portrait))
    }
}

/// An entry of one of the portrait tables, all of which must read.
fn framing(table: &Portraits, entry: &str) -> Result<Option<Framing>> {
    let mut frames = table.framings(&[(entry, entry)]);
    if !frames.refused.is_empty() || !frames.left_out.is_empty() {
        return Err(Error::Invalid("portrait data"));
    }
    Ok(frames.framings.pop())
}

fn portrait_effect(path: &str, plan: &mut Plan) -> Result<NamedParticle> {
    Ok(NamedParticle {
        path: path.to_owned(),
        set: plan.portrait_particle(path, Class::Hero)?,
    })
}

fn wearable(
    install: &Install,
    base: &ModelRig,
    path: &str,
    style: Option<&Style>,
    mut groups: Vec<Choice>,
    plan: &mut Plan,
) -> Result<Part> {
    let model = plan.static_model(path, Class::Hero)?;
    let bone_merge = if install.contains(&super::install::compiled(path)) {
        install.resource(path, |resource| {
            let rig = ModelRig::read(resource)?;
            rig.bone_merge_map(base)
                .into_iter()
                .map(|index| {
                    index
                        .map(|v| u16::try_from(v).map_err(|_| Error::Limit("wearable joint")))
                        .transpose()
                })
                .collect()
        })?
    } else {
        Vec::new()
    };
    if let Some(style) = style {
        groups.extend(style.groups.iter().cloned());
    }
    Ok(Part {
        model,
        skin: style.map_or(0, |s| s.skin),
        groups,
        bone_merge,
    })
}

fn unit_matches_owner(unit_name: &str, owner: &str) -> bool {
    if unit_name == owner {
        return true;
    }
    let Some(rest) = unit_name.strip_prefix(owner) else {
        return false;
    };
    let digits = rest.trim_start_matches('_');
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn number<T: std::str::FromStr>(value: &str) -> Result<T> {
    value
        .parse()
        .map_err(|_| Error::Invalid("numeric cosmetic field"))
}

fn read_item(item: &Kv, prefabs: &Kv) -> Result<Option<Item>> {
    let prefab = item.nonempty("prefab").unwrap_or_default();
    let mut parents = prefab.split_whitespace().filter_map(|key| prefabs.get(key));
    let slot = item
        .nonempty("item_slot")
        .or_else(|| parents.find_map(|p| p.nonempty("item_slot")));
    let Some(slot) = slot else { return Ok(None) };
    let mut styles = BTreeMap::new();
    let mut changes = Vec::new();
    for (key, value) in item.children_of("visuals") {
        if key == "styles" {
            for (id, entry) in value.children() {
                let groups = entry
                    .children_of("body_groups")
                    .iter()
                    .map(|(group, v)| {
                        Ok(Choice {
                            group: group.clone(),
                            selector: number(v.as_str().ok_or(Error::Invalid("style group"))?)?,
                        })
                    })
                    .collect::<Result<_>>()?;
                let style = Style {
                    model: entry.nonempty("model_player").map(str::to_owned),
                    skin: number(entry.nonempty("skin").unwrap_or("0"))?,
                    groups,
                };
                styles.insert(StyleId::named(id), style);
            }
        } else if key.starts_with("asset_modifier")
            && let Some(kind) = value.nonempty("type")
        {
            let fields = value
                .children()
                .iter()
                .filter(|(name, _)| !matches!(name.as_str(), "type" | "asset" | "modifier"))
                .filter_map(|(name, v)| {
                    Some(Field {
                        name: name.clone(),
                        value: v.as_str()?.to_owned(),
                    })
                })
                .collect();
            changes.push(Change {
                kind: kind.to_owned(),
                asset: value.nonempty("asset").unwrap_or_default().to_owned(),
                modifier: value.nonempty("modifier").unwrap_or_default().to_owned(),
                style: value.nonempty("style").map(StyleId::named),
                fields,
            });
        }
    }
    Ok(Some(Item {
        default: prefab.split_whitespace().any(|s| s == "default_item"),
        slot: slot.to_owned(),
        used_by: Vec::new(),
        model: item.nonempty("model_player").map(str::to_owned),
        variants: (1..=9)
            .filter_map(|number| {
                let model = item.nonempty(&format!("model_player{number}"))?;
                Some((number, model.to_owned()))
            })
            .collect(),
        styles,
        changes,
    }))
}

fn portrait(
    frame: Framing,
    [activity, fallback_activity]: [String; 2],
    plan: &mut Plan,
) -> Result<Portrait> {
    let camera = frame.camera;
    let light = frame.light;
    let background = frame
        .background
        .map(|b| -> Result<_> {
            Ok(Background {
                material: plan.distant_material(&b.material, Class::Interface)?,
                tints: b.tints,
            })
        })
        .transpose()?;
    Ok(Portrait {
        position: camera.position,
        angles: camera.angles,
        fov: camera.fov,
        far: camera.far,
        hide_particles: frame.hide_particles,
        activity,
        fallback_activity,
        pose: None,
        effect: None,
        background,
        light: Light {
            position: light.position,
            angles: light.angles,
            fov: light.fov,
            distance: light.distance,
            color: light.color,
            scale: light.scale,
            ambient: light.ambient,
            ambient_direction: light.ambient_direction,
            ambient_scale: light.ambient_scale,
            shadow: light.shadow,
            shadow_scale: light.shadow_scale,
            specular: light.specular,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota_assets::BodyPlace;

    #[test]
    fn a_form_that_names_a_portrait_the_game_does_not_have_is_an_error() {
        let install = Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let install = install.expect("open install");
        let cosmetics = Cosmetics::read(&install).expect("read portraits.txt");
        let rows = super::super::forms::rows().expect("the table");
        let named = rows.into_iter().find(|row| row.portrait.is_some());
        let mut row = named.expect("a form with a portrait of its own");
        let mut plan = Plan::new(gemdota_assets::Tier::Bc, 0);
        let looks = cosmetics
            .form(&install, &row, None, &mut plan)
            .expect("its looks");
        let portrait = looks.portrait.expect("its portrait");
        assert!(portrait.pose.is_some() && portrait.effect.is_some());
        row.portrait = Some("nobodys_portrait");
        let refused = cosmetics
            .form(&install, &row, None, &mut plan)
            .expect_err("no entry");
        let refused = refused.to_string();
        assert!(refused.contains("nobodys_portrait"), "{refused}");
        assert!(refused.contains(row.name), "{refused}");
    }

    #[test]
    fn a_form_wears_the_variants_of_the_items_that_its_row_names_and_no_others() {
        let install = Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let install = install.expect("open install");
        let cosmetics = Cosmetics::read(&install).expect("read items_game.txt");
        let units = super::super::catalog::Catalog::read(&install).expect("read the units");
        let rows = super::super::forms::rows().expect("the table");
        let dressed = rows.into_iter().find(|row| row.items.is_some());
        let mut row = dressed.expect("a form that wears something");
        let (folder, _) = row.model.rsplit_once('/').expect("a folder");
        let own = |unit: &&UnitTemplate| {
            let model = unit.model.as_deref().unwrap_or_default();
            unit.hero.is_some() && model.starts_with(folder)
        };
        let unit = units.iter().find(own);
        let mut plan = Plan::new(gemdota_assets::Tier::Bc, 0);
        let mut worn = |row: &_| {
            let looks = cosmetics.form(&install, row, unit, &mut plan)?;
            let slots = looks.equipment.into_iter().map(|item| item.slot);
            Ok::<Vec<_>, Error>(slots.collect())
        };
        assert_eq!(worn(&row).expect("its looks"), ["back", "legs", "tail"]);
        row.items = Some(9);
        let refused = worn(&row).expect_err("no such variant").to_string();
        assert!(refused.contains("model_player9"), "{refused}");
        row.items = None;
        assert!(worn(&row).expect("its looks").is_empty());
    }

    #[test]
    fn a_second_default_item_is_left_out_only_when_no_match_would_show_it() {
        let install = Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let install = install.expect("open install");
        let mut cosmetics = Cosmetics::read(&install).expect("read items_game.txt");
        let slots_of = |cosmetics: &Cosmetics, unit: &str| {
            let items = cosmetics.by_hero[unit]
                .iter()
                .map(|id| &cosmetics.items[id]);
            let items = items.filter(|item| item.default);
            items.map(|item| item.slot.clone()).collect::<Vec<_>>()
        };
        let has_two = |unit: &&String| {
            let slots = slots_of(&cosmetics, unit);
            slots.iter().collect::<BTreeSet<_>>().len() < slots.len()
        };
        let units: Vec<_> = cosmetics.by_hero.keys().filter(has_two).cloned().collect();
        let [unit] = &units[..] else {
            panic!("one unit has two default items for a slot: {units:?}");
        };
        let worn = cosmetics.select(unit, &[]).expect("the known mistake");
        let worn: Vec<_> = worn.iter().map(|worn| worn.selection.id()).collect();
        let left_out = cosmetics.by_hero[unit].iter().copied();
        let left_out = left_out.filter(|id| cosmetics.items[id].default && !worn.contains(id));
        let left_out: Vec<_> = left_out.collect();
        assert_eq!(left_out.len(), 1);
        for change in &mut cosmetics.items.get_mut(&left_out[0]).expect("it").changes {
            change
                .fields
                .retain(|field| field.name != "spawn_in_loadout_only");
        }
        let refused = cosmetics
            .select(unit, &[])
            .err()
            .expect("a second item in earnest");
        assert!(
            refused.to_string().contains("two items for a slot"),
            "{refused}"
        );
    }

    #[test]
    fn whatever_the_items_of_a_unit_have_about_them_has_its_place_on_the_model() {
        let install = Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let install = install.expect("open install");
        let cosmetics = Cosmetics::read(&install).expect("read items_game.txt");
        let units = super::super::catalog::Catalog::read(&install).expect("read the units");
        let mut plan = Plan::new(gemdota_assets::Tier::Bc, 0);
        let mut heroes = 0;
        let mut lost = Vec::new();
        for unit in units.iter().filter(|unit| unit.model.is_some()) {
            let Ok(looks) = cosmetics.assemble(&install, unit, &[], &mut plan) else {
                continue;
            };
            if looks.worn_effects.is_empty() {
                continue;
            }
            let entity = looks.changes.iter().rfind(|v| v.kind == "entity_model");
            let entity = entity.filter(|change| change.asset == unit.name);
            let base = entity.map_or(unit.model.as_deref(), |change| Some(&change.modifier));
            let read = |file: &heatel::Resource<'_>| Ok(ModelRig::read(file)?);
            let rig = install
                .resource(base.expect("a model"), read)
                .expect("its rig");
            for worn in &looks.worn_effects {
                for point in &worn.points {
                    let is_there = match &point.place {
                        BodyPlace::Attachment(name) => rig
                            .attachments
                            .iter()
                            .any(|own| own.name.eq_ignore_ascii_case(name)),
                        BodyPlace::Bone(name) => rig.bones.iter().any(|own| own.name == *name),
                        BodyPlace::World | BodyPlace::Origin | BodyPlace::Loose => true,
                    };
                    if !is_there {
                        let (_, name) = unit.name.split_once("dota_").expect("a unit");
                        lost.push((name, point.place.clone()));
                    }
                }
            }
            heroes += u32::from(unit.hero.is_some());
        }
        // Its table asks for what its model does not have, so the game too has it where the mine is.
        let missing = BodyPlace::Attachment("attach_hitloc".to_owned());
        assert_eq!(lost, [("techies_remote_mine", missing)]);
        assert_eq!(heroes, 78, "heroes of build 7029 whose own items have some");
    }

    #[test]
    fn effects_table_has_no_unit_rows_duplicating_default_wearables() {
        let install =
            Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR")).expect("open install");
        let cosmetics = Cosmetics::read(&install).expect("read items_game.txt");
        let units = super::super::catalog::Catalog::read(&install).expect("read the units");
        let mut plan = Plan::new(gemdota_assets::Tier::Bc, 0);
        let mut worn_by_wearables = BTreeSet::new();
        for unit in units
            .iter()
            .filter(|unit| unit.hero.is_none() && unit.model.is_some())
        {
            let Ok(looks) = cosmetics.assemble(&install, unit, &[], &mut plan) else {
                continue;
            };
            for worn in &looks.worn_effects {
                worn_by_wearables.insert((unit.name.clone(), worn.system.path.clone()));
            }
        }
        let rows = super::super::cues::rows().expect("read effects.tsv");
        super::super::cues::check_no_wearable_duplicates(&rows, &worn_by_wearables)
            .expect("no effects.tsv unit row may duplicate a default wearable effect");
        assert!(
            !worn_by_wearables.is_empty(),
            "non-hero default wearables must supply ambient FX"
        );
    }

    #[test]
    fn read_loadout_portraits_rejects_a_malformed_file_or_one_without_its_default() {
        for (label, bytes, expected_reason) in [
            ("non-UTF-8", &[0xff, 0xfe, 0xfd][..], "not UTF-8"),
            (
                "missing root",
                b"\"OtherRoot\" { \"a\" \"1\" }",
                "DOTAFullBodyLoadoutPortraitInfo",
            ),
            (
                "no default",
                b"\"DOTAFullBodyLoadoutPortraitInfo\" { \"DefaultActivity\" \"ACT_DOTA_LOADOUT\" }",
                "default loadout portrait",
            ),
        ] {
            let err =
                read_loadout_portraits(bytes).expect_err(&format!("{label} must fail cleanly"));
            let msg = err.to_string();
            assert!(
                msg.contains(LOADOUT_PORTRAITS_PATH) && msg.contains(expected_reason),
                "{label} error must name {LOADOUT_PORTRAITS_PATH} and reason {expected_reason:?}, got: {msg}"
            );
        }
    }
}
