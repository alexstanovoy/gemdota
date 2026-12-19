//! Offline cookers for Panorama-enabling HUD metadata:
//! `ShopCatalog`, `DefaultKeymap`, `AbilitySpecials`, and map overview bounds.
use super::fields::fixed;
use crate::{Error, Result};
use gemdota2_assets::{
    AbilityFxParams, AbilitySpecialEntry, AbilitySpecials, DefaultKeymap, KeyBinding,
    KeymapTemplate, ShopCatalog, ShopCategory, ShopItem, ShopTab, SpecialValue,
};
use heatel::keyvalues::{Kv, decode_text, parse_ordered};
use heatel_dota::{shops, tooltips::TooltipData};
use std::collections::{BTreeMap, BTreeSet};

/// Parsed `resource/overviews/<map>.txt` metadata in Source 2 world units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MapOverview {
    pub material: Option<String>,
    pub simple_material: Option<String>,
    /// Source 2 `[min_x, min_y, span, span]` overview bounds in whole world units.
    pub source_bounds: [i32; 4],
}

/// Parse a Source 2 overview definition (`resource/overviews/<map>.txt`).
pub(super) fn parse_overview(bytes: &[u8]) -> Option<MapOverview> {
    let text = decode_text(bytes).ok()?;
    let root = parse_ordered(&text).ok()?;
    let (_, block) = root.children().first()?;
    let pos_x = block.trimmed("pos_x")?.parse::<i32>().ok()?;
    let pos_y = block.trimmed("pos_y")?.parse::<i32>().ok()?;
    let scale = block.trimmed("scale")?.parse::<f32>().ok()?;
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    // Standard Source 2 overview texture spans `1024 * scale` (`2^10 * scale`) world units.
    let span = fixed(scale, 10).ok()?;
    if span <= 0 {
        return None;
    }
    let min_y = pos_y.checked_sub(span)?;
    Some(MapOverview {
        material: block.nonempty("material").map(str::to_owned),
        simple_material: block.nonempty("simple_material").map(str::to_owned),
        source_bounds: [pos_x, min_y, span, span],
    })
}

/// Cook `scripts/shops.txt`, `scripts/npc/items.txt`, and `scripts/npc/neutral_items.txt`
/// into a runtime-ready `ShopCatalog` with resolved `dotaoss_proto::ItemId`s.
pub fn cook_shop_catalog(
    shops_bytes: &[u8],
    items_bytes: &[u8],
    neutral_items_bytes: &[u8],
) -> Result<ShopCatalog> {
    let raw = shops::catalog(shops_bytes, items_bytes, neutral_items_bytes)?;
    let mut categories = Vec::with_capacity(raw.categories.len());
    for column in &raw.categories {
        let tab = match column.tab() {
            shops::ShopTab::Basic => ShopTab::Basic,
            shops::ShopTab::Upgrades => ShopTab::Upgrades,
            shops::ShopTab::Secret => ShopTab::Secret,
            shops::ShopTab::Side => ShopTab::Side,
            shops::ShopTab::Other => ShopTab::Other,
        };
        let mut items = Vec::with_capacity(column.items.len());
        for key in &column.items {
            let Some(item_id) = dotaoss_core::item_by_key(key) else {
                continue;
            };
            let secret_shop = raw.items.get(key).is_some_and(|entry| entry.secret_shop);
            items.push(ShopItem {
                item_id: item_id.0,
                key: key.clone(),
                secret_shop,
            });
        }
        if !items.is_empty() {
            categories.push(ShopCategory {
                name: column.name.clone(),
                tab,
                items,
            });
        }
    }
    let catalog = ShopCatalog { categories };
    catalog.validate()?;
    Ok(catalog)
}

#[derive(Clone, Debug)]
struct ParsedChord {
    key: String,
    alt: bool,
    ctrl: bool,
    shift: bool,
}

impl ParsedChord {
    fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.rsplit('+');
        let key = parts.next()?;
        if key.is_empty() || key.len() > 32 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let mut chord = Self {
            key: key.to_ascii_uppercase(),
            alt: false,
            ctrl: false,
            shift: false,
        };
        for part in parts {
            chord.add_modifier(part)?;
        }
        Some(chord)
    }

    fn add_modifier(&mut self, modifier: &str) -> Option<()> {
        let flag = if modifier.eq_ignore_ascii_case("ALT") {
            &mut self.alt
        } else if modifier.eq_ignore_ascii_case("CTRL") || modifier.eq_ignore_ascii_case("CONTROL")
        {
            &mut self.ctrl
        } else if modifier.eq_ignore_ascii_case("SHIFT") {
            &mut self.shift
        } else {
            return None;
        };
        if *flag {
            return None;
        }
        *flag = true;
        Some(())
    }

    fn format(&self) -> String {
        let mut out = String::new();
        if self.alt {
            out.push_str("ALT+");
        }
        if self.ctrl {
            out.push_str("CTRL+");
        }
        if self.shift {
            out.push_str("SHIFT+");
        }
        out.push_str(&self.key);
        out
    }
}

fn parse_binding(row: &Kv) -> Option<ParsedChord> {
    let key = row.as_str().or_else(|| row.trimmed("Key"))?;
    if key.is_empty() || key.eq_ignore_ascii_case("NONE") || key.eq_ignore_ascii_case("UNBOUND") {
        return None;
    }
    let mut chord = ParsedChord::parse(key)?;
    if let Some(modifiers) = row.nonempty("Modifier") {
        for flag in modifiers.split(['+', ' ']).filter(|v| !v.is_empty()) {
            chord.add_modifier(flag)?;
        }
    }
    Some(chord)
}

/// Cook `cfg/dotakeys.lst` templates (including `Commands/*/Dependency` derived chords)
/// into a runtime-ready `DefaultKeymap`.
pub fn cook_keymap(bytes: &[u8]) -> Result<DefaultKeymap> {
    if bytes.len() > 1 << 20 {
        return Err(Error::Limit("keymap size"));
    }
    let text = decode_text(bytes).map_err(|_| Error::Invalid("dotakeys encoding"))?;
    // `dotakeys.lst` writes a lone backslash as `"Key" "\"`, where a standard KV lexer
    // would otherwise see an escaped closing quote.
    let mut normalized = String::with_capacity(text.len());
    for line in text.lines() {
        if line
            .trim()
            .strip_prefix(r#""Key""#)
            .is_some_and(|value| value.trim() == r#""\""#)
        {
            normalized.push_str(r#""Key" \"#);
        } else {
            normalized.push_str(line);
        }
        normalized.push('\n');
    }
    let root = parse_ordered(&normalized).map_err(|_| Error::Invalid("dotakeys syntax"))?;
    let list = root
        .get("DOTAKeys")
        .ok_or(Error::Invalid("dotakeys root"))?;

    let mut templates = Vec::new();
    for (tpl_name, tpl_node) in list.children_of("Templates") {
        let Some(rows) = tpl_node.get("Keys").and_then(Kv::block) else {
            continue;
        };
        let mut direct: BTreeMap<&str, Option<ParsedChord>> = BTreeMap::new();
        let mut bindings = Vec::new();
        for (name, row) in rows {
            let chord = parse_binding(row);
            if let Some(ref parsed) = chord {
                bindings.push(KeyBinding {
                    chord: parsed.format(),
                    action: name.clone(),
                });
            }
            direct.insert(name.as_str(), chord);
        }
        for (name, row) in list
            .children_of("Commands")
            .iter()
            .flat_map(|(_, group)| group.children())
        {
            if direct.contains_key(name.as_str()) {
                continue;
            }
            let (Some(base), Some(modifier)) = (
                row.nonempty("Dependency"),
                row.nonempty("DependencyModifier"),
            ) else {
                continue;
            };
            if let Some(Some(base_chord)) = direct.get(base) {
                let mut derived = base_chord.clone();
                if derived.add_modifier(modifier).is_some() {
                    bindings.push(KeyBinding {
                        chord: derived.format(),
                        action: name.clone(),
                    });
                }
            }
        }
        templates.push(KeymapTemplate {
            name: tpl_name.clone(),
            bindings,
        });
    }

    let default_template = if templates.iter().any(|t| t.name == "ARROW") {
        "ARROW".to_owned()
    } else {
        templates
            .first()
            .map(|t| t.name.clone())
            .unwrap_or_default()
    };
    let keymap = DefaultKeymap {
        default_template,
        templates,
    };
    keymap.validate()?;
    Ok(keymap)
}

/// Cook ability and item KV special values from Valve NPC scripts (`items.txt`,
/// `npc_abilities.txt`, and hero scripts) using `heatel_dota::tooltips::TooltipData`.
pub fn cook_ability_specials(
    scripts: &[&[u8]],
    filter: Option<&BTreeSet<String>>,
) -> Result<AbilitySpecials> {
    cook_ability_specials_and_fx(scripts, filter).map(|(specials, _)| specials)
}

/// Cook both `AbilitySpecials` and typed `AbilityFxParams` (`affected_by_aoe_increase`,
/// `AbilityDuration`, `AbilityChannelTime`) in a single `TooltipData` pass, preserving
/// zero-valued levels at their exact indices.
pub fn cook_ability_specials_and_fx(
    scripts: &[&[u8]],
    filter: Option<&BTreeSet<String>>,
) -> Result<(AbilitySpecials, Vec<AbilityFxParams>)> {
    if scripts.is_empty() {
        return Ok((AbilitySpecials::default(), Vec::new()));
    }
    let parsed = TooltipData::read(&[], &[], scripts)?;
    let fmt_levels = |nums: &[f64]| -> Vec<String> {
        nums.iter()
            .take(32)
            .map(|&v| {
                if v == 0.0 {
                    "0".to_owned()
                } else {
                    v.to_string()
                }
            })
            .collect()
    };
    let map_positive_levels = |nums: &[f64]| -> Vec<Option<f32>> {
        nums.iter()
            .take(32)
            .map(|&v| {
                let f = v as f32;
                (f.is_finite() && f > 0.0).then_some(f)
            })
            .collect()
    };
    let has_positive = |nums: &[f64]| nums.iter().any(|&v| v.is_finite() && v > 0.0);

    let mut by_key: BTreeMap<String, Vec<SpecialValue>> = BTreeMap::new();
    let mut fx_params = Vec::new();
    let push_unique = |list: &mut Vec<SpecialValue>, name: String, levels: Vec<String>| {
        if !levels.is_empty() && !list.iter().any(|v| v.name.eq_ignore_ascii_case(&name)) {
            list.push(SpecialValue { name, levels });
        }
    };
    for (key, def) in parsed.definitions() {
        let include_def = filter.is_none_or(|allowed| allowed.contains(key));
        if include_def {
            let radius_raw = def
                .values
                .get("radius")
                .filter(|raw| raw.aoe_affected && has_positive(&raw.levels))
                .or_else(|| {
                    def.values
                        .values()
                        .find(|raw| raw.aoe_affected && has_positive(&raw.levels))
                });
            let duration_raw = def
                .value("abilityduration")
                .filter(|raw| has_positive(&raw.levels))
                .or_else(|| {
                    def.value("abilitychanneltime")
                        .filter(|raw| has_positive(&raw.levels))
                });
            let radius = radius_raw
                .map(|raw| map_positive_levels(&raw.levels))
                .unwrap_or_default();
            let duration_secs = duration_raw
                .map(|raw| map_positive_levels(&raw.levels))
                .unwrap_or_default();
            if !radius.is_empty() || !duration_secs.is_empty() {
                fx_params.push(AbilityFxParams {
                    ability: key.clone(),
                    radius,
                    duration_secs,
                });
            }
        }
        for (var_name, raw) in &def.values {
            if include_def && !raw.levels.is_empty() {
                let list = by_key.entry(key.clone()).or_default();
                push_unique(list, var_name.clone(), fmt_levels(&raw.levels));
            }
            for modifier in &raw.modifiers {
                if let heatel_dota::tooltips::ModifierSource::Talent(talent_key) = &modifier.source
                    && !modifier.values.is_empty()
                    && filter.is_none_or(|allowed| allowed.contains(talent_key))
                {
                    let levels = fmt_levels(&modifier.values);
                    let list = by_key.entry(talent_key.clone()).or_default();
                    push_unique(list, format!("bonus_{var_name}"), levels.clone());
                    push_unique(list, var_name.clone(), levels.clone());
                    push_unique(list, "value".to_owned(), levels);
                }
            }
            for (cond_key, cond_val) in &raw.conditional {
                if cond_key.starts_with("special_bonus_")
                    && !cond_val.levels.is_empty()
                    && filter.is_none_or(|allowed| allowed.contains(cond_key))
                {
                    let levels = fmt_levels(&cond_val.levels);
                    let list = by_key.entry(cond_key.clone()).or_default();
                    push_unique(list, format!("bonus_{var_name}"), levels.clone());
                    push_unique(list, var_name.clone(), levels.clone());
                    push_unique(list, "value".to_owned(), levels);
                }
            }
        }
    }
    let entries = by_key
        .into_iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(key, mut values)| {
            values.sort_by(|a, b| a.name.cmp(&b.name));
            AbilitySpecialEntry { key, values }
        })
        .collect();
    let specials = AbilitySpecials { entries };
    specials.validate()?;
    Ok((specials, fx_params))
}
