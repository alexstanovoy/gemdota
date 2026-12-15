//! Resolve a cooked Pack v8 `DefaultKeymap` template once at load. Interpret
//! binder names as data. In particular no console command in a profile is executed.
use crate::api::Perspective;
use alloc::{collections::BTreeMap, string::String};
use core::str::FromStr;
use dotaoss_proto::Team;
use gemdota2_assets::DefaultKeymap;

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
    /// Convert a standardized W3C `KeyboardEvent.code` string and modifier state
    /// into a canonical `Chord` without platform-specific host lookup tables.
    #[must_use]
    pub fn from_w3c_code(code: &str, alt: bool, ctrl: bool, shift: bool) -> Option<Self> {
        let token = w3c_code_token(code)?;
        let mut chord = Self::from_str(token).ok()?;
        chord.alt = alt;
        chord.ctrl = ctrl;
        chord.shift = shift;
        Some(chord)
    }

    /// Render a human-readable keybind label (e.g. `"Q"`, `"ALT+Q"`, `"SPACE"`).
    #[must_use]
    pub fn display(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("CTRL+");
        }
        if self.alt {
            out.push_str("ALT+");
        }
        if self.shift {
            out.push_str("SHIFT+");
        }
        let len = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len());
        if let Ok(key) = core::str::from_utf8(&self.name[..len]) {
            out.push_str(key);
        }
        out
    }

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

fn w3c_code_token(code: &str) -> Option<&str> {
    if let Some(letter) = code.strip_prefix("Key")
        && letter.len() == 1
        && letter.as_bytes()[0].is_ascii_alphabetic()
    {
        return Some(letter);
    }
    if let Some(digit) = code.strip_prefix("Digit")
        && digit.len() == 1
        && digit.as_bytes()[0].is_ascii_digit()
    {
        return Some(digit);
    }
    if let Some(fnum) = code.strip_prefix('F')
        && let Ok(n) = fnum.parse::<u8>()
        && (1..=12).contains(&n)
    {
        return Some(code);
    }
    Some(match code {
        "ArrowLeft" => "LEFT",
        "ArrowRight" => "RIGHT",
        "ArrowUp" => "UP",
        "ArrowDown" => "DOWN",
        "Home" => "HOME",
        "Space" => "SPACE",
        "Escape" => "ESCAPE",
        "Tab" => "TAB",
        "Enter" | "NumpadEnter" => "ENTER",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Minus" => "MINUS",
        "Equal" => "EQUALS",
        "Backslash" => "\\",
        "Backquote" => "`",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Semicolon" => ";",
        "Quote" => "'",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbilityKeybind {
    Slot(u8),
    Ultimate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackKey {
    TogglePause,
    Slower,
    Faster,
    SeekBack,
    SeekForward,
    Perspective(Perspective),
    FocusSeat(u8),
    CenterHero,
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
    ShopToggle,
    PurchaseQuickbuy,
    PurchaseSticky,
    TalentTree,
    Glyph,
    Scan,
    SelectCourier,
    SelectHero,
    CycleSelected,
    CycleSelectedPrev,
    Courier(crate::api::CourierCommand),
    TeamChat,
    AllChat,
    Cancel,
    Pause,
    Playback(PlaybackKey),
}

/// Resolve a stock Panorama `DOTASettingsKeyBinder` `bind="..."` or `dotakeys.lst` action name.
#[must_use]
pub fn action_hotkey(name: &str) -> Option<Hotkey> {
    action(name)
}

fn action(name: &str) -> Option<Hotkey> {
    use Hotkey::*;
    match name {
        "HeroSelect" => Some(SelectHero),
        "CourierSelect" => Some(SelectCourier),
        "ControlGroupCycle" => Some(CycleSelected),
        "ControlGroupCyclePrev" => Some(CycleSelectedPrev),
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
        "TalentTree" | "LearnStats" => Some(TalentTree),
        "ScoreboardToggle" | "SpectatorScoreboard" => Some(Scoreboard),
        "ShopToggle" => Some(ShopToggle),
        "PurchaseQuickbuy" => Some(PurchaseQuickbuy),
        "PurchaseSticky" => Some(PurchaseSticky),
        "ChatTeam" | "ChatTeam2" => Some(TeamChat),
        "ChatGlobal" | "ChatGlobal2" => Some(AllChat),
        "SpectatorPause" => Some(Playback(PlaybackKey::TogglePause)),
        "SpectatorIncreaseReplaySpeed" => Some(Playback(PlaybackKey::Faster)),
        "SpectatorDecreaseReplaySpeed" => Some(Playback(PlaybackKey::Slower)),
        "SpectatorFOWBoth" => Some(Playback(PlaybackKey::Perspective(Perspective::Spectator))),
        "SpectatorFOWRadient" => Some(Playback(PlaybackKey::Perspective(Perspective::Team(
            Team::Radiant,
        )))),
        "SpectatorFOWDire" => Some(Playback(PlaybackKey::Perspective(Perspective::Team(
            Team::Dire,
        )))),
        "Escape" => Some(Cancel),
        "Pause" => Some(Pause),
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    bindings: BTreeMap<Chord, Hotkey>,
    playback: BTreeMap<Chord, PlaybackKey>,
    extra_actions: BTreeMap<String, Chord>,
    default_bindings: BTreeMap<Chord, Hotkey>,
    default_playback: BTreeMap<Chord, PlaybackKey>,
    default_extra_actions: BTreeMap<String, Chord>,
}

impl Default for Keys {
    fn default() -> Self {
        Self {
            bindings: BTreeMap::new(),
            playback: BTreeMap::new(),
            extra_actions: BTreeMap::new(),
            default_bindings: BTreeMap::new(),
            default_playback: BTreeMap::new(),
            default_extra_actions: BTreeMap::new(),
        }
        .with_playback_defaults()
    }
}

impl Keys {
    /// Load a named template (or `keymap.default_template` when `None`) from a
    /// cooked Pack v8 `DefaultKeymap`.
    pub fn from_keymap(keymap: &DefaultKeymap, template: Option<&str>) -> Result<Self, KeyError> {
        let name = template.unwrap_or(&keymap.default_template);
        let preset = keymap.template(name).ok_or(KeyError::Template)?;
        let mut keys = BTreeMap::new();
        let mut playback = BTreeMap::new();
        let mut extra_actions = BTreeMap::new();
        for entry in &preset.bindings {
            let Some(intent) = action(&entry.action) else {
                if let Ok(chord) = entry.chord.parse::<Chord>() {
                    extra_actions.entry(entry.action.clone()).or_insert(chord);
                }
                continue;
            };
            let chord = entry.chord.parse::<Chord>()?;
            if let Hotkey::Playback(pb) = intent {
                if playback.insert(chord, pb).is_some_and(|old| old != pb) {
                    return Err(KeyError::Conflict);
                }
            } else if keys.insert(chord, intent).is_some_and(|old| old != intent) {
                return Err(KeyError::Conflict);
            }
        }
        for (&chord, &pb) in &playback {
            keys.entry(chord).or_insert(Hotkey::Playback(pb));
        }
        let default_bindings = keys.clone();
        let default_playback = playback.clone();
        let default_extra_actions = extra_actions.clone();
        Ok(Self {
            bindings: keys,
            playback,
            extra_actions,
            default_bindings,
            default_playback,
            default_extra_actions,
        })
    }

    /// Install standard TAB scoreboard, HOME hero-center, 1-0 focus, and
    /// playback transport bindings without overriding imported profile keys.
    #[must_use]
    pub fn with_playback_defaults(mut self) -> Self {
        let mut bind = |name: &str, hotkey: Hotkey| {
            if let Ok(chord) = name.parse::<Chord>() {
                self.bindings.entry(chord).or_insert(hotkey);
                if let Hotkey::Playback(pb) = hotkey {
                    self.playback.entry(chord).or_insert(pb);
                }
            }
        };
        bind("TAB", Hotkey::Scoreboard);
        bind("`", Hotkey::Scoreboard);
        bind("ESCAPE", Hotkey::Cancel);
        bind("F9", Hotkey::Pause);
        bind("HOME", Hotkey::Playback(PlaybackKey::CenterHero));
        bind("SPACE", Hotkey::Playback(PlaybackKey::TogglePause));
        bind("[", Hotkey::Playback(PlaybackKey::Slower));
        bind("MINUS", Hotkey::Playback(PlaybackKey::Slower));
        bind("]", Hotkey::Playback(PlaybackKey::Faster));
        bind("EQUALS", Hotkey::Playback(PlaybackKey::Faster));
        bind("LEFT", Hotkey::Playback(PlaybackKey::SeekBack));
        bind("LEFTARROW", Hotkey::Playback(PlaybackKey::SeekBack));
        bind("RIGHT", Hotkey::Playback(PlaybackKey::SeekForward));
        bind("RIGHTARROW", Hotkey::Playback(PlaybackKey::SeekForward));
        bind("F1", Hotkey::SelectHero);
        bind("F2", Hotkey::SelectCourier);
        bind(
            "F3",
            Hotkey::Playback(PlaybackKey::Perspective(Perspective::Spectator)),
        );
        for (name, seat) in [
            ("1", 0),
            ("2", 1),
            ("3", 2),
            ("4", 3),
            ("5", 4),
            ("6", 5),
            ("7", 6),
            ("8", 7),
            ("9", 8),
            ("0", 9),
        ] {
            bind(name, Hotkey::Playback(PlaybackKey::FocusSeat(seat)));
        }
        for (name, pb) in [
            (
                "F1",
                PlaybackKey::Perspective(Perspective::Team(Team::Radiant)),
            ),
            (
                "F2",
                PlaybackKey::Perspective(Perspective::Team(Team::Dire)),
            ),
        ] {
            if let Ok(chord) = name.parse::<Chord>() {
                self.playback.entry(chord).or_insert(pb);
            }
        }
        self.default_bindings = self.bindings.clone();
        self.default_playback = self.playback.clone();
        self
    }

    /// Look up the primary chord currently bound to a stock Panorama bind name.
    #[must_use]
    pub fn chord_for_action(&self, name: &str) -> Option<Chord> {
        let Some(target) = action(name) else {
            return self.extra_actions.get(name).copied();
        };
        if let Hotkey::Playback(pb) = target {
            return self
                .playback
                .iter()
                .find(|&(_, &entry)| entry == pb)
                .map(|(&chord, _)| chord);
        }
        self.bindings
            .iter()
            .find(|&(_, &hk)| hk == target)
            .map(|(&chord, _)| chord)
    }

    /// Rebind a stock Panorama bind action to `chord`, replacing any prior chord for that action
    /// and clearing any conflicting owner of `chord`.
    pub fn rebind_action(&mut self, name: &str, chord: Chord) -> Result<Hotkey, KeyError> {
        let target = action(name).ok_or(KeyError::Syntax)?;
        if let Hotkey::Playback(pb) = target {
            self.playback.retain(|_, entry| *entry != pb);
            self.playback.insert(chord, pb);
            self.bindings.retain(|_, hk| *hk != target);
            self.bindings.entry(chord).or_insert(target);
        } else {
            self.bindings.retain(|_, hk| *hk != target);
            self.bindings.insert(chord, target);
        }
        Ok(target)
    }

    /// Remove any chord bound to a stock Panorama bind action.
    pub fn unbind_action(&mut self, name: &str) -> bool {
        let Some(target) = action(name) else {
            return false;
        };
        let before_bindings = self.bindings.len();
        let before_playback = self.playback.len();
        self.bindings.retain(|_, hk| *hk != target);
        if let Hotkey::Playback(pb) = target {
            self.playback.retain(|_, entry| *entry != pb);
        }
        self.bindings.len() != before_bindings || self.playback.len() != before_playback
    }

    /// Restore the cooked `DefaultKeymap` + default playback bindings loaded at startup.
    pub fn reset_defaults(&mut self) {
        self.bindings = self.default_bindings.clone();
        self.playback = self.default_playback.clone();
        self.extra_actions = self.default_extra_actions.clone();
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
        self.bindings.get(&chord).copied()
    }

    pub fn lookup_playback(&self, chord: Chord) -> Option<PlaybackKey> {
        if let Some(Hotkey::Playback(pb)) = self.bindings.get(&chord).copied() {
            return Some(pb);
        }
        self.playback.get(&chord).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use gemdota2_assets::{KeyBinding, KeymapTemplate};

    #[test]
    fn live_keybind_rebind_and_reset_defaults_roundtrip() {
        let map = DefaultKeymap {
            default_template: "default".into(),
            templates: vec![KeymapTemplate {
                name: "default".into(),
                bindings: vec![
                    KeyBinding {
                        action: "HeroAttack".into(),
                        chord: "A".into(),
                    },
                    KeyBinding {
                        action: "HeroStop".into(),
                        chord: "S".into(),
                    },
                    KeyBinding {
                        action: "ShopToggle".into(),
                        chord: "B".into(),
                    },
                ],
            }],
        };
        let mut keys = Keys::from_keymap(&map, None)
            .unwrap()
            .with_playback_defaults();
        assert_eq!(keys.chord_for_action("HeroAttack").unwrap().display(), "A");
        assert_eq!(keys.chord_for_action("HeroStop").unwrap().display(), "S");

        // Rebind HeroAttack to ALT+X and verify lookup & display.
        let alt_x = Chord::from_w3c_code("KeyX", true, false, false).unwrap();
        assert_eq!(alt_x.display(), "ALT+X");
        keys.rebind_action("HeroAttack", alt_x).unwrap();
        assert_eq!(keys.chord_for_action("HeroAttack"), Some(alt_x));
        assert_eq!(keys.lookup("A".parse().unwrap()), None);
        assert_eq!(keys.lookup(alt_x), Some(Hotkey::Attack));

        // Rebinding ShopToggle onto S replaces HeroStop cleanly (zero conflict).
        let key_s = Chord::from_w3c_code("KeyS", false, false, false).unwrap();
        keys.rebind_action("ShopToggle", key_s).unwrap();
        assert_eq!(keys.lookup(key_s), Some(Hotkey::ShopToggle));
        assert_eq!(keys.chord_for_action("HeroStop"), None);

        // Reset restores cooked DefaultKeymap baseline.
        keys.reset_defaults();
        assert_eq!(keys.chord_for_action("HeroAttack").unwrap().display(), "A");
        assert_eq!(keys.chord_for_action("HeroStop").unwrap().display(), "S");
        assert_eq!(keys.chord_for_action("ShopToggle").unwrap().display(), "B");
    }
}
