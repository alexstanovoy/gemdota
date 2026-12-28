//! Offline cookers for Panorama-enabling HUD metadata:
//! `ShopCatalog`, `DefaultKeymap`, and map overview bounds.
use super::fields::fixed;
use crate::{Error, Result};
use gemdota2_assets::{
    DefaultKeymap, KeyBinding, KeymapTemplate, MinimapIcon, ShopCatalog, ShopCategory, ShopItem,
    ShopTab,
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
pub(super) fn parse_overview(bytes: &[u8]) -> Result<MapOverview> {
    let text = decode_text(bytes)?;
    let root = parse_ordered(&text)?;
    let (_, block) = root
        .children()
        .first()
        .ok_or(Error::Invalid("map overview root"))?;
    let pos_x = block
        .trimmed("pos_x")
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or(Error::Invalid("map overview pos_x"))?;
    let pos_y = block
        .trimmed("pos_y")
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or(Error::Invalid("map overview pos_y"))?;
    let scale = block
        .trimmed("scale")
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|scale| scale.is_finite() && *scale > 0.0)
        .ok_or(Error::Invalid("map overview scale"))?;
    // Standard Source 2 overview texture spans `1024 * scale` (`2^10 * scale`) world units.
    let span = fixed(scale, 10)?;
    if span <= 0 {
        return Err(Error::Invalid("map overview span"));
    }
    let min_y = pos_y
        .checked_sub(span)
        .ok_or(Error::Invalid("map overview min_y"))?;
    Ok(MapOverview {
        material: block.nonempty("material").map(str::to_owned),
        simple_material: block.nonempty("simple_material").map(str::to_owned),
        source_bounds: [pos_x, min_y, span, span],
    })
}

/// The icons that `mod_textures.txt` takes from the sheet of `material`, in the order of names.
pub(super) fn sheet_icons(mod_textures: &[u8], material: &str) -> Result<Vec<MinimapIcon>> {
    let text = decode_text(mod_textures)?;
    let root = parse_ordered(&text)?;
    let mut icons = BTreeMap::new();
    let mut blocks: Vec<&Kv> = vec![&root];
    while let Some(block) = blocks.pop() {
        for (name, entry) in block.children() {
            let is_here = entry
                .trimmed("file")
                .is_some_and(|file| file.eq_ignore_ascii_case(material));
            if !is_here {
                blocks.push(entry);
                continue;
            }
            let side = |key| entry.trimmed(key).and_then(|side| side.parse::<u16>().ok());
            let sides = [side("x"), side("y"), side("width"), side("height")];
            let [Some(x), Some(y), Some(width @ 1..), Some(height @ 1..)] = sides else {
                return Err(Error::Invalid("a region of the minimap's sheet"));
            };
            let region = [x, y, width, height];
            icons.insert(name.to_owned(), region);
        }
    }
    let icons = icons.into_iter();
    Ok(icons
        .map(|(name, region)| MinimapIcon { name, region })
        .collect())
}

/// Cook `scripts/shops.txt`, `scripts/npc/items.txt`, and `scripts/npc/neutral_items.txt`
/// into a runtime-ready `ShopCatalog` with resolved `dotaoss_proto::ItemId`s.
pub fn cook_shop_catalog(
    shops_bytes: &[u8],
    items_bytes: &[u8],
    neutral_items_bytes: &[u8],
    ability_ids_bytes: &[u8],
) -> Result<ShopCatalog> {
    let raw = shops::catalog(shops_bytes, items_bytes, neutral_items_bytes)?;
    let numbers = item_numbers(ability_ids_bytes)?;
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
            let game_number = numbers.get(key).copied();
            items.push(ShopItem {
                item_id: item_id.0,
                key: key.clone(),
                secret_shop,
                game_number: game_number.ok_or(Error::Invalid("a shop item without a number"))?,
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

/// The numbers of the items in `scripts/npc/npc_ability_ids.txt`, by their keys.
fn item_numbers(ability_ids_bytes: &[u8]) -> Result<BTreeMap<String, u32>> {
    let text = decode_text(ability_ids_bytes)?;
    let root = parse_ordered(&text)?;
    let mut numbers = BTreeMap::new();
    let files = root.children().iter();
    let groups = files.flat_map(|(_, file)| file.children());
    let items = groups.filter(|(name, _)| name.eq_ignore_ascii_case("ItemAbilities"));
    for (_, group) in items.flat_map(|(_, items)| items.children()) {
        for (key, _) in group.children() {
            let number = group.trimmed(key).and_then(|number| number.parse().ok());
            let number = number.ok_or(Error::Invalid("the number of an item"))?;
            numbers.insert(key.to_owned(), number);
        }
    }
    Ok(numbers)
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
    use gemdota2_wire::locale::{encode_cooked_locale, strip_gender_prefix};
    use heatel::keyvalues::{decode_text, ordered_localization_table};

    let mut merged: BTreeMap<String, String> = BTreeMap::new();
    for raw in tables {
        let decoded = decode_text(raw)?;
        for (key, mut value) in ordered_localization_table(&decoded) {
            strip_gender_prefix(&mut value);
            merged.insert(key, value);
        }
    }
    let out = encode_cooked_locale(&merged).map_err(|_| Error::Limit("cooked locale"))?;
    Ok((out, merged.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_have_the_numbers_of_the_file_and_abilities_are_no_items() {
        let numbers = item_numbers(
            br#""DOTAAbilityIDs" {
                "Version" "1"
                "UnitAbilities" { "Locked" { "axe_culling_blade" "5010" } }
                "ItemAbilities" { "Locked" { "item_blink" "1" "item_boots" "29" } }
            }"#,
        );
        let wanted = [("item_blink", 1), ("item_boots", 29)];
        let wanted = wanted.map(|(key, number)| (key.to_owned(), number));
        assert_eq!(numbers.unwrap(), BTreeMap::from(wanted));
    }

    #[test]
    fn an_item_with_words_for_a_number_is_refused() {
        let numbers = item_numbers(
            br#""DOTAAbilityIDs" { "ItemAbilities" { "Locked" { "item_blink" "one" } } }"#,
        );
        let why = numbers.unwrap_err().to_string();
        assert!(why.contains("the number of an item"), "{why}");
    }
}
