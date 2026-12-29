//! Cook stock `dota_addons/hero_demo/` VScripts, Panorama JS, and emoticon definitions into
//! compact typed [`HeroDemoAddon`] metadata for `dotaoss_client_sdk::hero_demo`, with zero
//! hard-coded button-to-cheat mappings or unit lists.
use crate::{Error, Install, Plan, Result};
use gemdota_assets::{
    HeroDemoAddon, HeroDemoArgKind, HeroDemoEmoticon, HeroDemoHandler, HeroDemoJsAction,
    HeroDemoUnitSpawner, Id, Link, Texture,
    texture::{Class, Role},
};
use heatel::{
    Budget, Resource,
    keyvalues::{decode_text, parse_ordered},
    panorama::{Panel as XmlPanel, layout_from_resource},
};
use std::collections::{BTreeMap, BTreeSet};

const ADDON_GAME_MODE_LUA: &str = "scripts/vscripts/addon_game_mode.lua";
const EVENTS_LUA: &str = "scripts/vscripts/events.lua";
const HUD_HERO_DEMO_VJS: &str = "panorama/scripts/hud_hero_demo.vjs_c";
const HUD_HERO_DEMO_VXML: &str = "panorama/layout/custom_game/hud_hero_demo.vxml_c";
const EMOTICONS_TXT: &str = "scripts/emoticons.txt";

pub(crate) fn cook_hero_demo_addon(
    install: &Install,
    plan: &mut Plan,
    match_core_roots: &mut BTreeMap<String, BTreeSet<Id>>,
) -> Result<Option<HeroDemoAddon>> {
    if !install.contains(ADDON_GAME_MODE_LUA)
        || !install.contains(EVENTS_LUA)
        || !install.contains(HUD_HERO_DEMO_VJS)
    {
        return Ok(None);
    }

    let addon_lua = read_script(install, ADDON_GAME_MODE_LUA)?;
    let events_lua = read_script(install, EVENTS_LUA)?;
    let vjs_bytes = install.read(HUD_HERO_DEMO_VJS)?;
    let js_src = extract_vjs_source(&vjs_bytes).map_err(|e| script_error(HUD_HERO_DEMO_VJS, e))?;

    let listeners = parse_lua_listeners(&addon_lua);
    let handler_bodies = parse_lua_handlers(&events_lua);
    let mut modifier_consts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut handlers = Vec::new();
    for (event, handler_name) in &listeners {
        let Some(body) = handler_bodies.get(handler_name) else {
            continue;
        };
        let (calls, strings, mut constants, other_team) = analyze_lua_body(body);
        // Fold ALL_CAPS constants from any sibling Lua modifier file referenced by string
        // (e.g. `"lm_take_no_damage"` -> `scripts/vscripts/lm_take_no_damage.lua`).
        for s in &strings {
            if is_ident_like(s) {
                let rel = format!("scripts/vscripts/{s}.lua");
                if install.contains(&rel) {
                    if !modifier_consts.contains_key(&rel) {
                        let source = strip_lua_comments(&read_script(install, &rel)?);
                        modifier_consts.insert(rel.clone(), extract_constants(&source));
                    }
                    for c in &modifier_consts[&rel] {
                        if !constants.contains(c) {
                            constants.push(c.clone());
                        }
                    }
                }
            }
        }
        handlers.push(HeroDemoHandler {
            event: event.clone(),
            calls,
            strings,
            constants,
            other_team,
        });
    }

    let js_actions = parse_js_actions(js_src);
    let normal = parse_js_string_array(js_src, "normalCreeps");
    let super_c = parse_js_string_array(js_src, "superCreeps");
    let mega_c = parse_js_string_array(js_src, "megaCreeps");
    let small = parse_js_string_array(js_src, "smallCampNeutrals");
    let medium = parse_js_string_array(js_src, "mediumCampNeutrals");
    let large = parse_js_string_array(js_src, "largeCampNeutrals");
    let ancient = parse_js_string_array(js_src, "ancientCampNeutrals");

    let mut cook_unit_icon = |unit_name: &str| -> Result<Option<Link<Texture>>> {
        let path = format!("panorama/images/heroes/{unit_name}_png.vtex_c");
        if install.contains(&path) {
            let link = plan.texture(&path, Class::Interface, Role::Colour)?;
            match_core_roots
                .entry(format!("hero_demo/{path}"))
                .or_default()
                .insert(link.id());
            Ok(Some(link))
        } else {
            Ok(None)
        }
    };

    let mut build_spawners =
        |icons: &[String], spawns: &[String]| -> Result<Vec<HeroDemoUnitSpawner>> {
            let mut out = Vec::new();
            let mut seen = BTreeSet::new();
            for (icon_unit, spawn_unit) in icons.iter().zip(spawns.iter()) {
                if !seen.insert(spawn_unit.clone()) {
                    continue;
                }
                let icon = cook_unit_icon(icon_unit)?;
                out.push(HeroDemoUnitSpawner {
                    icon_unit: icon_unit.clone(),
                    spawn_unit: spawn_unit.clone(),
                    icon,
                });
            }
            Ok(out)
        };

    let lane_creep_tiers = vec![
        build_spawners(&normal, &normal)?,
        build_spawners(&normal, &super_c)?,
        build_spawners(&normal, &mega_c)?,
    ];
    let neutral_camps = vec![
        build_spawners(&small, &small)?,
        build_spawners(&medium, &medium)?,
        build_spawners(&large, &large)?,
        build_spawners(&ancient, &ancient)?,
    ];

    let emoticons = cook_hud_emoticons(install, plan, match_core_roots)?;

    Ok(Some(HeroDemoAddon {
        handlers,
        js_actions,
        lane_creep_tiers,
        neutral_camps,
        emoticons,
    }))
}

fn cook_hud_emoticons(
    install: &Install,
    plan: &mut Plan,
    match_core_roots: &mut BTreeMap<String, BTreeSet<Id>>,
) -> Result<Vec<HeroDemoEmoticon>> {
    if !install.contains(HUD_HERO_DEMO_VXML) || !install.contains(EMOTICONS_TXT) {
        return Ok(Vec::new());
    }
    let vxml_bytes = install.read(HUD_HERO_DEMO_VXML)?;
    let resource = Resource::parse(&vxml_bytes)?;
    let mut budget = Budget::new(64 << 20);
    let layout = layout_from_resource(&resource, &mut budget)?;
    let mut needed_keys = BTreeSet::new();
    if let Some(root) = &layout.root {
        collect_emoticon_keys(root, &mut needed_keys);
    }
    if needed_keys.is_empty() {
        return Ok(Vec::new());
    }

    let emo_bytes = install.read(EMOTICONS_TXT)?;
    let emo_text = decode_text(&emo_bytes)?;
    let emo_doc = parse_ordered(&emo_text)?;
    let mut by_key: BTreeMap<String, String> = BTreeMap::new();
    if let Some(root) = emo_doc.get("emoticons") {
        for (id_str, entry) in root.children() {
            let Some(image_name) = entry.nonempty("image_name") else {
                continue;
            };
            by_key.insert(id_str.to_ascii_lowercase(), image_name.to_owned());
            if let Some(aliases) = entry.get("aliases") {
                for (_, alias_val) in aliases.children() {
                    if let Some(alias) = alias_val.as_str() {
                        by_key.insert(alias.to_ascii_lowercase(), image_name.to_owned());
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    for key in needed_keys {
        let lookup = key.to_ascii_lowercase();
        let Some(image_name) = by_key.get(&lookup) else {
            continue;
        };
        let stem = image_name.trim_end_matches(".png");
        let path = format!("panorama/images/emoticons/{stem}_png.vtex_c");
        if install.contains(&path) {
            let texture = plan.texture(&path, Class::Interface, Role::Colour)?;
            match_core_roots
                .entry(format!("hero_demo/{path}"))
                .or_default()
                .insert(texture.id());
            out.push(HeroDemoEmoticon {
                alias: key,
                texture,
            });
        }
    }
    Ok(out)
}

fn collect_emoticon_keys(panel: &XmlPanel, out: &mut BTreeSet<String>) {
    if panel.kind == "DOTAEmoticon" {
        for attr_name in ["alias", "emoticonid"] {
            if let Some(val) = panel.attr(attr_name)
                && !val.trim().is_empty()
            {
                out.insert(val.trim().to_owned());
            }
        }
    }
    for child in &panel.children {
        collect_emoticon_keys(child, out);
    }
}

fn script_error(path: &str, source: Error) -> Error {
    Error::Import {
        path: path.to_owned(),
        source: Box::new(source),
    }
}

fn script_text(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| Error::Invalid("UTF-8 script text"))
}

fn read_script(install: &Install, path: &str) -> Result<String> {
    let bytes = install.read(path)?;
    let text = script_text(&bytes).map_err(|e| script_error(path, e))?;
    Ok(text.to_owned())
}

/// Compiled Source 2 `.vjs_c` carries UTF-8 JS source inside its DATA block.
fn extract_vjs_source(bytes: &[u8]) -> Result<&str> {
    let needle = b"function ";
    let start = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .ok_or(Error::Invalid("JS source block"))?;
    let tail = &bytes[start..];
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    script_text(&tail[..end])
}

fn strip_lua_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let mut in_single = false;
        let mut in_double = false;
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut cut = line.len();
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' && (in_single || in_double) {
                i += 2;
                continue;
            }
            if b == b'"' && !in_single {
                in_double = !in_double;
            } else if b == b'\'' && !in_double {
                in_single = !in_single;
            } else if !in_single && !in_double && b == b'-' && bytes.get(i + 1) == Some(&b'-') {
                cut = i;
                break;
            }
            i += 1;
        }
        out.push_str(&line[..cut]);
        out.push('\n');
    }
    out
}

fn parse_lua_listeners(src: &str) -> Vec<(String, String)> {
    let cleaned = strip_lua_comments(src);
    let mut out = Vec::new();
    for line in cleaned.lines() {
        let Some(pos) = line.find("RegisterListener") else {
            continue;
        };
        let rest = &line[pos..];
        let strings = extract_quoted_strings(rest);
        let Some(event) = strings.first() else {
            continue;
        };
        // Match `self:OnFoo(` or `CHeroDemo, 'OnFoo'`.
        let handler = if let Some(self_pos) = rest.find("self:") {
            take_ident(&rest[self_pos + 5..])
        } else {
            strings.get(1).cloned().unwrap_or_default()
        };
        if !event.is_empty() && !handler.is_empty() {
            out.push((event.clone(), handler));
        }
    }
    out
}

fn parse_lua_handlers(src: &str) -> BTreeMap<String, String> {
    let cleaned = strip_lua_comments(src);
    let mut starts: Vec<(usize, String)> = Vec::new();
    let mut offset = 0;
    for line in cleaned.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(after) = trimmed.strip_prefix("function CHeroDemo:") {
            let name = take_ident(after);
            if !name.is_empty() {
                starts.push((offset, name));
            }
        }
        offset += line.len();
    }
    let mut out = BTreeMap::new();
    for (i, (start, name)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(cleaned.len(), |(next, _)| *next);
        out.insert(name.clone(), cleaned[*start..end].to_owned());
    }
    out
}

fn analyze_lua_body(body: &str) -> (Vec<String>, Vec<String>, Vec<String>, Option<bool>) {
    // Skip the `function CHeroDemo:Name(...)` header line so the handler's own name isn't recorded as a call.
    let body_after_sig = body.split_once('\n').map_or("", |(_, rest)| rest);
    let calls = extract_calls(body_after_sig);
    let strings = extract_quoted_strings(body_after_sig);
    let constants = extract_constants(body_after_sig);
    let other_team = detect_other_team(body_after_sig);
    (calls, strings, constants, other_team)
}

fn detect_other_team(body: &str) -> Option<bool> {
    // Stock `events.lua` computes spawn team via:
    //   if PlayerResource:GetTeam(...) == self.m_nALLIES_TEAM then
    //       nTeamNumber = self.m_nENEMIES_TEAM   (enemy => Some(true))
    //       nTeamNumber = self.m_nALLIES_TEAM    (ally  => Some(false))
    let cond_pos = body.find("GetTeam")?;
    let after = &body[cond_pos..];
    let eq_pos = after.find("==")?;
    let then_pos = after[eq_pos..].find("then")? + eq_pos;
    let cmp_rhs = after[eq_pos + 2..then_pos].trim();
    let after_then = &after[then_pos + 4..];
    let else_pos = after_then.find("else")?;
    let then_branch = &after_then[..else_pos];
    let assign_pos = then_branch.find('=')?;
    let assigned = then_branch[assign_pos + 1..]
        .lines()
        .next()?
        .trim()
        .trim_end_matches(';');
    if cmp_rhs.is_empty() || assigned.is_empty() {
        return None;
    }
    Some(assigned != cmp_rhs)
}

fn strip_js_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let b = bytes[i];
        if (in_single || in_double) && b == b'\\' && i + 1 < bytes.len() {
            out.push(b as char);
            out.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }
        if !in_single && !in_double {
            if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'\'' && !in_double {
            in_single = !in_single;
        }
        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&src[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn parse_js_actions(src: &str) -> Vec<HeroDemoJsAction> {
    let cleaned = strip_js_comments(src);
    let src = cleaned.as_str();
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = src[cursor..].find("function ") {
        let start = cursor + rel + "function ".len();
        let fn_name = take_ident(&src[start..]);
        let Some(brace_rel) = src[start..].find('{') else {
            break;
        };
        let body_start = start + brace_rel + 1;
        let Some(body_end) = find_matching_brace(src, body_start) else {
            break;
        };
        let body = &src[body_start..body_end];
        if !fn_name.is_empty() {
            if let Some(ev_pos) = body.find("FireCustomGameEvent_Str") {
                let after = &body[ev_pos + "FireCustomGameEvent_Str".len()..];
                let after = after.trim_start_matches(['\'', '"']);
                let strings = extract_quoted_strings(after);
                let event = strings.into_iter().next();
                if let Some(event) = event {
                    let arg_kind = if body.contains("GetSelectedEntities") {
                        if body.contains("GetPlayerOwnerID") && body.contains("IsRealHero") {
                            HeroDemoArgKind::SelectedNonOwnEntity
                        } else {
                            HeroDemoArgKind::SelectedEntity
                        }
                    } else if body.contains("HeroPickerImage") && body.contains("heroid") {
                        HeroDemoArgKind::SelectedHeroIdFacet
                    } else {
                        HeroDemoArgKind::None
                    };
                    out.push(HeroDemoJsAction {
                        js_fn: fn_name,
                        event,
                        argument_kind: arg_kind,
                    });
                }
            } else if body.contains("DOTADemoHeroEquippedItems")
                && body.contains("GetHeroNameForHeroID")
            {
                out.push(HeroDemoJsAction {
                    js_fn: fn_name,
                    event: "DOTADemoHeroEquippedItems".to_owned(),
                    argument_kind: HeroDemoArgKind::SelectedHeroKey,
                });
            }
        }
        cursor = body_end + 1;
    }
    out
}

fn parse_js_string_array(src: &str, var_name: &str) -> Vec<String> {
    let mut cursor = 0;
    while let Some(rel) = src[cursor..].find(var_name) {
        let after = cursor + rel + var_name.len();
        let rest = src[after..].trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            if let Some(after_br) = after_eq.strip_prefix('[')
                && let Some(close) = after_br.find(']')
            {
                return extract_quoted_strings(&after_br[..close]);
            }
        }
        cursor = after;
    }
    Vec::new()
}

fn find_matching_brace(src: &str, body_start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut depth = 1usize;
    let mut i = body_start;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if !in_single && !in_double {
            if b == b'{' {
                depth += 1;
            } else if b == b'}' {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

fn take_ident(s: &str) -> String {
    let s = s.trim_start();
    let len = s
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    s[..len].to_owned()
}

fn is_ident_like(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn extract_quoted_strings(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let q = bytes[i];
        if q == b'"' || q == b'\'' {
            let start = i + 1;
            i += 1;
            while i < bytes.len() && bytes[i] != q {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < bytes.len() {
                let s = &src[start..i];
                if !out.iter().any(|prev: &String| prev == s) {
                    out.push(s.to_owned());
                }
            }
        }
        i += 1;
    }
    out
}

fn extract_calls(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single && !in_double && (b.is_ascii_alphabetic() || b == b'_') {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes.get(j) == Some(&b'(') {
                let ident = &src[start..i];
                if !matches!(
                    ident,
                    "if" | "elseif" | "while" | "for" | "function" | "return"
                ) && !out.iter().any(|prev: &String| prev == ident)
                {
                    out.push(ident.to_owned());
                }
            }
            continue;
        }
        i += 1;
    }
    out
}

fn extract_constants(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single && !in_double && b.is_ascii_uppercase() {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_uppercase() || bytes[i].is_ascii_digit() || bytes[i] == b'_')
            {
                i += 1;
            }
            let ident = &src[start..i];
            if ident.contains('_')
                && ident.len() >= 4
                && !bytes.get(i).is_some_and(u8::is_ascii_lowercase)
                && !out.iter().any(|prev: &String| prev == ident)
            {
                out.push(ident.to_owned());
            }
            continue;
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dota_dir() -> PathBuf {
        PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR"))
    }

    #[test]
    fn unreadable_scripts_fail_the_cook_and_name_the_file() {
        const MODIFIER_LUA: &str = "scripts/vscripts/lm_shield.lua";
        const BAD_TEXT: &[u8] = b"function \xff\0";
        let scripts: [(&str, &[u8]); 4] = [
            (
                ADDON_GAME_MODE_LUA,
                b"RegisterListener( \"Shield\", function(...) return self:OnShield( ... ) end )",
            ),
            (
                EVENTS_LUA,
                b"function CHeroDemo:OnShield( data )\n\thHero:AddNewModifier( hHero, nil, \"lm_shield\", nil )\nend\n",
            ),
            (HUD_HERO_DEMO_VJS, b"DATA\0function Shield() {}\0"),
            (MODIFIER_LUA, b"return { MODIFIER_PROPERTY_SHIELD }"),
        ];
        let root = gemdota_scratch::Scratch::new("hero_demo_scripts");
        let mut broken = vec![(HUD_HERO_DEMO_VJS, &b"DATA"[..], "invalid JS source block")];
        broken.extend(scripts.map(|(path, _)| (path, BAD_TEXT, "invalid UTF-8 script text")));

        for (broken_path, broken_bytes, reason) in broken {
            for (path, bytes) in scripts {
                let file = root.join(path);
                std::fs::create_dir_all(file.parent().expect("script directory")).expect("mkdir");
                let bytes = if path == broken_path {
                    broken_bytes
                } else {
                    bytes
                };
                std::fs::write(file, bytes).expect("write script");
            }
            let mut install = Install::open(dota_dir()).expect("open install");
            install
                .push_fallback_dir(root.path())
                .expect("mount scripts");
            let mut plan = Plan::new(gemdota_assets::Tier::Bc, 0);
            let error = cook_hero_demo_addon(&install, &mut plan, &mut BTreeMap::new())
                .expect_err("a broken script must not cook into an empty panel");
            assert_eq!(
                error.to_string(),
                format!("import of {broken_path} failed: {reason}")
            );
        }
    }

    #[test]
    fn cooks_real_stock_hero_demo_addon() {
        let dota_dir = dota_dir();
        let mut install = Install::open(&dota_dir).expect("open install");
        let demo_root = dota_dir
            .parent()
            .expect("game root")
            .join("dota_addons/hero_demo");
        install
            .push_fallback_dir(&demo_root)
            .expect("mount hero_demo");

        let mut plan = Plan::new(gemdota_assets::Tier::Bc, 0);
        let mut roots = BTreeMap::new();
        let addon = cook_hero_demo_addon(&install, &mut plan, &mut roots)
            .expect("cook addon")
            .expect("addon present");

        assert!(
            addon.handlers.len() >= 25,
            "handlers={}",
            addon.handlers.len()
        );
        for (js_fn, expected_event, expected_arg) in [
            (
                "LevelUpSelectedHeroes",
                "LevelUpHero",
                HeroDemoArgKind::SelectedEntity,
            ),
            (
                "MaxLevelUpSelectedHeroes",
                "MaxLevelUpHero",
                HeroDemoArgKind::SelectedEntity,
            ),
            (
                "SpawnEnemy",
                "SpawnEnemyButtonPressed",
                HeroDemoArgKind::SelectedHeroIdFacet,
            ),
            (
                "SpawnAlly",
                "SpawnAllyButtonPressed",
                HeroDemoArgKind::SelectedHeroIdFacet,
            ),
            (
                "SpawnSelf",
                "DOTADemoHeroEquippedItems",
                HeroDemoArgKind::SelectedHeroKey,
            ),
            (
                "RemoveSelectedHeroes",
                "RemoveHeroButtonPressed",
                HeroDemoArgKind::SelectedNonOwnEntity,
            ),
            (
                "ToggleInvulnerability",
                "ToggleInvulnerabilityHero",
                HeroDemoArgKind::SelectedEntity,
            ),
            (
                "ScepterSelectedHeroes",
                "ScepterHero",
                HeroDemoArgKind::SelectedEntity,
            ),
            (
                "ShardSelectedHeroes",
                "ShardHero",
                HeroDemoArgKind::SelectedEntity,
            ),
            (
                "ChangeTeam",
                "ChangeTeamButtonPressed",
                HeroDemoArgKind::SelectedEntity,
            ),
            (
                "ResetSelectedHeroes",
                "ResetHero",
                HeroDemoArgKind::SelectedEntity,
            ),
            ("Disconnect", "LeaveButtonPressed", HeroDemoArgKind::None),
        ] {
            let js = addon
                .js_actions
                .iter()
                .find(|j| j.js_fn == js_fn)
                .unwrap_or_else(|| panic!("missing cooked js action {js_fn}"));
            assert_eq!(js.event, expected_event, "js_fn={js_fn}");
            assert_eq!(js.argument_kind, expected_arg, "js_fn={js_fn}");
        }
        let enemy = addon
            .handlers
            .iter()
            .find(|h| h.event == "SpawnEnemyButtonPressed")
            .expect("enemy handler");
        assert_eq!(enemy.other_team, Some(true));
        let ally = addon
            .handlers
            .iter()
            .find(|h| h.event == "SpawnAllyButtonPressed")
            .expect("ally handler");
        assert_eq!(ally.other_team, Some(false));
        let invuln = addon
            .handlers
            .iter()
            .find(|h| h.event == "ToggleInvulnerabilityHero")
            .expect("invuln handler");
        assert!(
            invuln
                .constants
                .iter()
                .any(|c| c.starts_with("MODIFIER_PROPERTY_ABSOLUTE_NO_DAMAGE_")),
            "missing folded modifier constants: {:?}",
            invuln.constants
        );
        assert_eq!(addon.lane_creep_tiers[0].len(), 4);
        assert_eq!(addon.lane_creep_tiers[1].len(), 4);
        assert_eq!(addon.lane_creep_tiers[2].len(), 4);
        assert!(addon.neutral_camps.iter().all(|c| !c.is_empty()));
        assert_eq!(addon.emoticons.len(), 7, "emoticons={:?}", addon.emoticons);
        let unique_tex: BTreeSet<_> = addon.emoticons.iter().map(|e| e.texture).collect();
        assert_eq!(unique_tex.len(), 7, "7 distinct rune emoticon textures");

        let vxml_bytes = install
            .read(HUD_HERO_DEMO_VXML)
            .expect("read hud_hero_demo");
        let vxml_res = Resource::parse(&vxml_bytes).expect("parse vxml");
        let mut budget = Budget::new(64 << 20);
        let demo_layout = layout_from_resource(&vxml_res, &mut budget).expect("demo layout");
        assert!(
            demo_layout
                .snippets
                .iter()
                .any(|s| s.name == "NeutralSpawner"),
            "missing stock NeutralSpawner snippet in hud_hero_demo.vxml_c"
        );

        let picker_bytes = install
            .read("panorama/layout/ui_hero_picker.vxml_c")
            .expect("read ui_hero_picker");
        let picker_res = Resource::parse(&picker_bytes).expect("parse picker res");
        let picker_layout = layout_from_resource(&picker_res, &mut budget).expect("picker layout");
        assert!(
            picker_layout
                .snippets
                .iter()
                .any(|s| s.name == "HeroPickerCard"),
            "missing stock HeroPickerCard snippet in ui_hero_picker.vxml_c"
        );
    }
}
