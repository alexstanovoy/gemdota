//! Offline cookers for Panorama-enabling HUD metadata:
//! `ShopCatalog`, `DefaultKeymap`, and map overview bounds.
use super::fields::fixed;
use crate::{Error, Result};
use gemdota2_assets::{
    DefaultKeymap, KeyBinding, KeymapTemplate, ShopCatalog, ShopCategory, ShopItem, ShopTab,
};
use heatel::keyvalues::{Kv, decode_text, parse_ordered};
use heatel_dota::shops;
use std::collections::BTreeMap;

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

/// Merge ordered raw Valve localization tables into one compact sorted binary
/// `GD2LOC\0\x01` table (stripping `#|gender|#` prefixes identically to `Locale::extend`).
pub(super) fn cook_locale_table<'a>(
    tables: impl IntoIterator<Item = &'a [u8]>,
) -> Result<(Vec<u8>, usize)> {
    use heatel::keyvalues::{decode_text, ordered_localization_table};

    const COOKED_LOCALE_MAGIC: &[u8; 8] = b"GD2LOC\0\x01";
    let mut merged: BTreeMap<String, String> = BTreeMap::new();
    for raw in tables {
        let decoded = decode_text(raw)?;
        for (key, mut value) in ordered_localization_table(&decoded) {
            if let Some((gender, _)) = value.strip_prefix("#|").and_then(|s| s.split_once("|#"))
                && gender.bytes().all(|c| c.is_ascii_alphabetic())
            {
                value.drain(..4 + gender.len());
            }
            merged.insert(key, value);
        }
    }
    let count = u32::try_from(merged.len()).map_err(|_| Error::Limit("cooked locale entries"))?;
    let keys_len: usize = merged.keys().map(String::len).sum();
    let vals_len: usize = merged.values().map(String::len).sum();
    let (Ok(keys_len_u32), Ok(vals_len_u32)) =
        (u32::try_from(keys_len), u32::try_from(vals_len))
    else {
        return Err(Error::Limit("cooked locale payload size"));
    };
    let write_varint = |mut val: u32, out: &mut Vec<u8>| {
        loop {
            let byte = (val & 0x7f) as u8;
            val >>= 7;
            if val == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    };
    let mut out = Vec::with_capacity(20 + merged.len() * 3 + keys_len + vals_len);
    out.extend_from_slice(COOKED_LOCALE_MAGIC);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&keys_len_u32.to_le_bytes());
    out.extend_from_slice(&vals_len_u32.to_le_bytes());
    for key in merged.keys() {
        let len = u32::try_from(key.len()).map_err(|_| Error::Limit("cooked locale key"))?;
        write_varint(len, &mut out);
    }
    for val in merged.values() {
        let len = u32::try_from(val.len()).map_err(|_| Error::Limit("cooked locale val"))?;
        write_varint(len, &mut out);
    }
    for key in merged.keys() {
        out.extend_from_slice(key.as_bytes());
    }
    for val in merged.values() {
        out.extend_from_slice(val.as_bytes());
    }
    Ok((out, merged.len()))
}
