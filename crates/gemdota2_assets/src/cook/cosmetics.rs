//! Item selection happens at cook time from the disclosed loadout. Keep the
//! original order, including repeated asset_modifier keys and style predicates.
use crate::appearance::StyleId;
use std::collections::{BTreeMap, BTreeSet};

use super::{Install, Plan, UnitTemplate, catalog::scale};
use crate::{
    Appearance, Error, Result, Selection,
    appearance::{Background, Choice, Equipment, Field, Light, Part, Portrait, Visual},
    texture::Class,
};
use heatel::{
    keyvalues::{Kv, parse_ordered},
    model::ModelRig,
};
use heatel_dota::portraits;

#[derive(Default)]
pub struct Cosmetics {
    items: BTreeMap<u32, Item>,
    by_hero: BTreeMap<String, Vec<u32>>,
    portraits: Vec<u8>,
    portrait_default_activity: Option<String>,
    portrait_extras: BTreeMap<String, PortraitExtra>,
}

#[derive(Clone, Default)]
struct PortraitExtra {
    activity: Option<String>,
    specular: Option<[f32; 3]>,
}

struct Item {
    default: bool,
    slot: String,
    model: Option<String>,
    styles: BTreeMap<StyleId, Style>,
    changes: Vec<Change>,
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
            .then(|| plan.particle(replacement, Class::Hero))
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
    fn changes(&self) -> impl Iterator<Item = &Change> {
        self.item
            .changes
            .iter()
            .filter(|m| m.style.is_none_or(|id| id == self.selection.style()))
    }
}

impl Cosmetics {
    pub fn read(install: &Install) -> Result<Self> {
        let portraits = install.read("scripts/npc/portraits.txt")?;
        let (portrait_default_activity, portrait_extras) = scan_portrait_extras(&portraits);
        let mut registry = Self {
            portraits,
            portrait_default_activity,
            portrait_extras,
            ..Self::default()
        };
        let bytes = install.read("scripts/items/items_game.txt")?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Invalid("items_game text"))?;
        let tree = parse_ordered(text.trim_start_matches('\u{feff}'))?;
        let game = tree
            .get("items_game")
            .ok_or(Error::Invalid("items_game root"))?;
        let prefabs = game.get("prefabs").ok_or(Error::Invalid("item prefabs"))?;
        for (key, item) in game.children_of("items") {
            let heroes = item.children_of("used_by_heroes");
            if heroes.is_empty() {
                continue;
            }
            let id = key.parse::<u32>().map_err(|_| Error::Invalid("item id"))?;
            let Some(item) = read_item(item, prefabs)? else {
                continue;
            };
            for (hero, enabled) in heroes {
                if enabled.as_str() != Some("0") {
                    registry.by_hero.entry(hero.clone()).or_default().push(id);
                }
            }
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
                return Err(Error::Invalid("duplicate default slot"));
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
        let selected = self.select(&unit.name, choices)?;
        let mut base = unit
            .model
            .as_deref()
            .ok_or(Error::Invalid("template without a model"))?;
        let mut size = unit.scale;
        let mut skin = 0;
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
        let base_part = Part {
            model: plan.model(base, class)?,
            skin,
            groups: groups.remove(base).unwrap_or_default(),
            bone_merge: Vec::new(),
        };
        let mut equipment = Vec::new();
        if !selected.is_empty() {
            let rig = install.resource(base, |resource| Ok(ModelRig::read(resource)?))?;
            let mut make = |path: &str, style: Option<&Style>| {
                let path = models.get(path).copied().unwrap_or(path);
                let choices = groups.get(path).cloned().unwrap_or_default();
                wearable(install, &rig, path, style, choices, plan)
            };
            for active in &selected {
                let model = active
                    .style
                    .and_then(|s| s.model.as_deref())
                    .or(active.item.model.as_deref());
                let wearable = model.map(|path| make(path, active.style)).transpose()?;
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
            portrait,
        })
    }

    /// Cook the stock `"default"` portrait entry from `scripts/npc/portraits.txt`
    /// as the generic fallback camera/lighting/background for units lacking a custom entry.
    pub fn default_portrait(&self, plan: &mut Plan) -> Result<Option<Portrait>> {
        if self.portraits.is_empty() {
            return Ok(None);
        }
        self.portrait_for("default", plan)
    }

    fn portrait_for(&self, model: &str, plan: &mut Plan) -> Result<Option<Portrait>> {
        let lower = model.to_ascii_lowercase();
        let default_extra = self.portrait_extras.get("default");
        let own_extra = self.portrait_extras.get(&lower);
        let activity = own_extra
            .and_then(|e| e.activity.as_deref())
            .or(self.portrait_default_activity.as_deref())
            .or_else(|| default_extra.and_then(|e| e.activity.as_deref()))
            .unwrap_or("ACT_DOTA_CAPTURE")
            .to_owned();
        let specular = own_extra
            .and_then(|e| e.specular)
            .or_else(|| default_extra.and_then(|e| e.specular))
            .unwrap_or([0.0; 3]);
        portrait(&self.portraits, model, activity, specular, plan)
    }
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
        model: item.nonempty("model_player").map(str::to_owned),
        styles,
        changes,
    }))
}

fn parse_rgb_255(raw: &str) -> Option<[f32; 3]> {
    let mut parts = raw.split_whitespace().map(|s| s.parse::<f32>().ok());
    let rgb = [parts.next()??, parts.next()??, parts.next()??];
    rgb.iter()
        .all(|v| v.is_finite() && (0.0..=255.0).contains(v))
        .then_some(rgb)
}

/// Lightweight brace/quote scan over `scripts/npc/portraits.txt` extracting
/// `PortraitAnimationActivity` and `PortraitSpecularColor` per top-level entry
/// without choking on non-strict Valve comments or unquoted fragments.
fn scan_portrait_extras(bytes: &[u8]) -> (Option<String>, BTreeMap<String, PortraitExtra>) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return (None, BTreeMap::new());
    };
    let mut default_activity: Option<String> = None;
    let mut out: BTreeMap<String, PortraitExtra> = BTreeMap::new();
    let raw = text.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut in_portraits = false;
    let mut current_entry: Option<String> = None;
    let mut pending_key: Option<String> = None;
    let mut last_quoted: Option<String> = None;
    while i < raw.len() {
        match raw[i] {
            b'/' if raw.get(i + 1) == Some(&b'/') => {
                while i < raw.len() && raw[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' => {
                let start = i + 1;
                let end = text[start..]
                    .find(['"', '\n'])
                    .map_or(raw.len(), |n| start + n);
                let tok = &text[start..end];
                if depth == 1 && in_portraits {
                    if let Some(key) = pending_key.take() {
                        if key.eq_ignore_ascii_case("DefaultActivity")
                            && !tok.is_empty()
                            && tok.len() <= 128
                        {
                            default_activity = Some(tok.to_owned());
                        }
                    } else {
                        pending_key = Some(tok.to_owned());
                    }
                } else if depth == 2 && in_portraits {
                    if let Some(key) = pending_key.take() {
                        if let Some(entry_name) = &current_entry {
                            if key.eq_ignore_ascii_case("PortraitAnimationActivity")
                                && !tok.is_empty()
                                && tok.len() <= 128
                            {
                                out.entry(entry_name.clone()).or_default().activity =
                                    Some(tok.to_owned());
                            } else if key.eq_ignore_ascii_case("PortraitSpecularColor")
                                && let Some(rgb) = parse_rgb_255(tok)
                            {
                                out.entry(entry_name.clone()).or_default().specular = Some(rgb);
                            }
                        }
                    } else {
                        pending_key = Some(tok.to_owned());
                    }
                }
                last_quoted = Some(tok.to_owned());
                i = end.saturating_add(1);
            }
            b'{' => {
                depth += 1;
                pending_key = None;
                match (depth, in_portraits) {
                    (1, false) => {
                        in_portraits = last_quoted
                            .as_deref()
                            .is_some_and(|k| k.eq_ignore_ascii_case("Portraits"));
                    }
                    (2, true) => {
                        current_entry = last_quoted.as_deref().map(str::to_ascii_lowercase);
                    }
                    _ => {}
                }
                i += 1;
            }
            b'}' => {
                if depth == 2 && in_portraits {
                    current_entry = None;
                } else if depth == 1 && in_portraits {
                    in_portraits = false;
                }
                pending_key = None;
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    (default_activity, out)
}

fn portrait(
    bytes: &[u8],
    model: &str,
    activity: String,
    specular: [f32; 3],
    plan: &mut Plan,
) -> Result<Option<Portrait>> {
    let mut frames = portraits::framings(bytes, &[(model, model)])?;
    if !frames.refused.is_empty() || !frames.left_out.is_empty() {
        return Err(Error::Invalid("portrait data"));
    }
    let Some(frame) = frames.framings.pop() else {
        return Ok(None);
    };
    let camera = frame.camera;
    let light = frame.light;
    let background = frame
        .background
        .map(|b| -> Result<_> {
            Ok(Background {
                material: plan.material(&b.material, Class::Interface)?,
                tints: b.tints,
            })
        })
        .transpose()?;
    Ok(Some(Portrait {
        position: camera.position,
        angles: camera.angles,
        fov: camera.fov,
        far: camera.far,
        hide_particles: frame.hide_particles,
        activity,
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
            specular,
        },
    }))
}
