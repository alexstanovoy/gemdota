//! Resolve a shipped DOTAKeys template once at load. Interpret binder names
//! as data. In particular no console command in a profile is executed.
use alloc::collections::BTreeMap;
use core::str::FromStr;
use heatel::keyvalues::{Kv, decode_text, parse_ordered};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    Size,
    Syntax,
    Template,
    Chord,
    Conflict,
}

/// Platform key name in the game's vocabulary, folded once without allocation.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub struct Chord {
    name: [u8; 32],
    alt: bool,
    ctrl: bool,
    shift: bool,
}

impl FromStr for Chord {
    type Err = KeyError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut parts = text.rsplit('+');
        let key = parts.next().ok_or(KeyError::Chord)?;
        let mut name = [0; 32];
        if key.is_empty() || key.len() > name.len() || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(KeyError::Chord);
        }
        name[..key.len()].copy_from_slice(key.as_bytes());
        name.make_ascii_uppercase();
        let mut result = Self {
            name,
            alt: false,
            ctrl: false,
            shift: false,
        };
        for part in parts {
            result.add(part)?;
        }
        Ok(result)
    }
}

impl Chord {
    fn add(&mut self, modifier: &str) -> Result<(), KeyError> {
        let flag = if modifier.eq_ignore_ascii_case("ALT") {
            &mut self.alt
        } else if modifier.eq_ignore_ascii_case("CTRL") || modifier.eq_ignore_ascii_case("CONTROL")
        {
            &mut self.ctrl
        } else if modifier.eq_ignore_ascii_case("SHIFT") {
            &mut self.shift
        } else {
            return Err(KeyError::Chord);
        };
        if *flag {
            return Err(KeyError::Chord);
        }
        *flag = true;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbilityKeybind {
    Slot(u8),
    Ultimate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    Cast(AbilityKeybind),
    Quick(AbilityKeybind),
    Alternate(AbilityKeybind),
    Learn,
    Attack,
    Move,
    Hold,
    Stop,
    Scoreboard,
    Glyph,
    Scan,
    SelectCourier,
    SelectHero,
    Courier(crate::api::CourierCommand),
    TeamChat,
    AllChat,
    Cancel,
}

fn action(name: &str) -> Option<Hotkey> {
    use Hotkey::*;
    match name {
        "HeroSelect" => Some(SelectHero),
        "CourierSelect" => Some(SelectCourier),
        "CourierDeliver" => Some(Courier(crate::api::CourierCommand::Deliver)),
        "CourierBurst" | "CourierHaste" => Some(Courier(crate::api::CourierCommand::SpeedBurst)),
        "CourierShield" => Some(Courier(crate::api::CourierCommand::Shield)),
        "ActivateGlyph" => Some(Glyph),
        "ActivateRadar" | "ActivateScan" => Some(Scan),
        "HeroAttack" => Some(Attack),
        "HeroMove" => Some(Move),
        "HeroHold" => Some(Hold),
        "HeroStop" => Some(Stop),
        "LearnAbilities" => Some(Learn),
        "ScoreboardToggle" => Some(Scoreboard),
        "ChatTeam" | "ChatTeam2" => Some(TeamChat),
        "ChatGlobal" | "ChatGlobal2" => Some(AllChat),
        "Escape" => Some(Cancel),
        _ => {
            let name = name
                .strip_suffix("Alternate2")
                .or_else(|| name.strip_suffix("Alternate"))
                .unwrap_or(name);
            let (binder, mode): (&str, fn(AbilityKeybind) -> Hotkey) =
                if let Some(key) = name.strip_suffix("AutoCast") {
                    (key, Alternate)
                } else if let Some(key) = name.strip_suffix("QuickCast") {
                    (key, Quick)
                } else {
                    (name, Cast)
                };
            let slot = match binder {
                "AbilityPrimary1" => AbilityKeybind::Slot(0),
                "AbilityPrimary2" => AbilityKeybind::Slot(1),
                "AbilityPrimary3" => AbilityKeybind::Slot(2),
                "AbilitySecondary1" => AbilityKeybind::Slot(3),
                "AbilitySecondary2" => AbilityKeybind::Slot(4),
                "AbilityUltimate" => AbilityKeybind::Ultimate,
                _ => return None,
            };
            Some(mode(slot))
        }
    }
}

fn binding(row: &Kv) -> Result<Option<Chord>, KeyError> {
    let Some(key) = row.as_str().or_else(|| row.trimmed("Key")) else {
        return Ok(None);
    };
    if key.is_empty() || key.eq_ignore_ascii_case("NONE") || key.eq_ignore_ascii_case("UNBOUND") {
        return Ok(None);
    }
    let mut chord = key.parse::<Chord>()?;
    if let Some(modifiers) = row.nonempty("Modifier") {
        for flag in modifiers.split(['+', ' ']).filter(|v| !v.is_empty()) {
            chord.add(flag)?;
        }
    }
    Ok(Some(chord))
}

pub struct Keys(BTreeMap<Chord, Hotkey>);

impl Keys {
    pub fn import(bytes: &[u8], template: &str) -> Result<Self, KeyError> {
        if bytes.len() > 1 << 20 {
            return Err(KeyError::Size);
        }
        let text = decode_text(bytes).map_err(|_| KeyError::Syntax)?;
        // The list writes a lone backslash as a literal key, where a
        // general KeyValues lexer would see an escaped closing quote.
        let mut normalized = alloc::string::String::with_capacity(text.len());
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
        let root = parse_ordered(&normalized).map_err(|_| KeyError::Syntax)?;
        let list = root.get("DOTAKeys").ok_or(KeyError::Syntax)?;
        let rows = list
            .get("Templates")
            .and_then(|v| v.get(template))
            .and_then(|v| v.get("Keys"))
            .and_then(Kv::block)
            .ok_or(KeyError::Template)?;
        let mut keys = BTreeMap::new();
        let mut direct = BTreeMap::new();
        let mut insert = |key, intent| {
            if keys.insert(key, intent).is_some_and(|old| old != intent) {
                Err(KeyError::Conflict)
            } else {
                Ok(())
            }
        };
        for (name, row) in rows {
            if let Some(intent) = action(name) {
                let chord = binding(row)?;
                direct.insert(name.as_str(), chord);
                if let Some(key) = chord {
                    insert(key, intent)?;
                }
            }
        }
        for (name, row) in list
            .children_of("Commands")
            .iter()
            .flat_map(|(_, group)| group.children())
        {
            if direct.contains_key(name.as_str()) {
                continue;
            }
            let (Some(intent), Some(base), Some(modifier)) = (
                action(name),
                row.nonempty("Dependency"),
                row.nonempty("DependencyModifier"),
            ) else {
                continue;
            };
            if let Some(&Some(mut chord)) = direct.get(base) {
                chord.add(modifier)?;
                insert(chord, intent)?;
            }
        }
        Ok(Self(keys))
    }

    pub(crate) fn command(&self, mut chord: Chord) -> Option<(Hotkey, bool)> {
        if let Some(key) = self.lookup(chord) {
            return Some((key, false));
        }
        if !chord.shift {
            return None;
        }
        chord.shift = false;
        Some((self.lookup(chord)?, true))
    }

    pub fn lookup(&self, chord: Chord) -> Option<Hotkey> {
        self.0.get(&chord).copied()
    }
}
