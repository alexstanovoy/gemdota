//! Resolve a cooked Pack v8 `DefaultKeymap` template once at load. Interpret
//! binder names as data. In particular no console command in a profile is executed.
use crate::api::Perspective;
use crate::squad::GroupAct;
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use core::str::FromStr;
use dotaoss_proto::{ItemSlot, Team};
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
    /// Whether both are of one key, whatever is held with it.
    #[must_use]
    pub fn is_same_key(self, other: Self) -> bool {
        self.name == other.name
    }

    /// Whether it is of the key that a host calls `code`. The game says `LEFTARROW` for an arrow.
    #[must_use]
    pub fn is_of_code(self, code: &str) -> bool {
        let Some(token) = w3c_code_token(code) else {
            return false;
        };
        let end = self.name.iter().position(|&b| b == 0);
        let name = &self.name[..end.unwrap_or(self.name.len())];
        let arrow = name.strip_suffix(b"ARROW").unwrap_or(name);
        [name, arrow]
            .iter()
            .any(|name| name.eq_ignore_ascii_case(token.as_bytes()))
    }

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

    /// The name of the key as the game writes it in its window of settings: `Q`, `UP`, `SHIFT-RETURN`.
    #[must_use]
    pub fn display(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("CTRL-");
        }
        if self.alt {
            out.push_str("ALT-");
        }
        if self.shift {
            out.push_str("SHIFT-");
        }
        let len = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len());
        if let Ok(key) = core::str::from_utf8(&self.name[..len]) {
            let arrow = key.strip_suffix("ARROW").filter(|side| !side.is_empty());
            out.push_str(match arrow.unwrap_or(key) {
                "ENTER" => "RETURN",
                key => key,
            });
        }
        out
    }

    /// This key with ALT held, and nothing for one that is pressed with ALT already.
    fn with_alt(self) -> Option<Self> {
        (!self.alt).then_some(Self { alt: true, ..self })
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

/// The wheel among the codes of keys, which can be bound like one of them.
pub const WHEEL_UP: &str = "WheelUp";
pub const WHEEL_DOWN: &str = "WheelDown";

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
        WHEEL_UP => "MWHEELUP",
        WHEEL_DOWN => "MWHEELDOWN",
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

/// What a chord casts, by its place in the interface. An item is cast like an ability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbilityKeybind {
    Slot(u8),
    Ultimate,
    Item(ItemSlot),
}

impl AbilityKeybind {
    /// A place by the stock name of its binder, without the way it is cast.
    fn from_binder(name: &str) -> Option<Self> {
        Some(match name {
            "AbilityPrimary1" => Self::Slot(0),
            "AbilityPrimary2" => Self::Slot(1),
            "AbilityPrimary3" => Self::Slot(2),
            "AbilitySecondary1" => Self::Slot(3),
            "AbilitySecondary2" => Self::Slot(4),
            "AbilityUltimate" => Self::Ultimate,
            "InventoryTP" => Self::Item(ItemSlot::TOWN_PORTAL),
            "InventoryNeutral" => Self::Item(ItemSlot::NEUTRAL),
            _ => {
                let place = name.strip_prefix("Inventory")?.parse::<u8>().ok()?;
                let main = 1..=dotaoss_core::rules::INVENTORY_SLOTS as u8;
                let slot = ItemSlot::new(main.contains(&place).then_some(place - 1)?)?;
                Self::Item(slot)
            }
        })
    }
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
    Scoreboard,
}

/// What a key with CTRL or SHIFT does with what is in hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SquadCommand {
    Group(u8, GroupAct),
    StepBack,
}

/// What the keys of the open talent tree learn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TalentPick {
    Left,
    Right,
    Attributes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    Cast(AbilityKeybind),
    Quick(AbilityKeybind),
    Alternate(AbilityKeybind),
    Learn,
    Attack,
    Move,
    MoveDirection,
    Patrol,
    Hold,
    Stop,
    Scoreboard,
    ShopToggle,
    PurchaseQuickbuy,
    PurchaseSticky,
    TalentTree,
    /// Heeded only while the tree is open. The same keys do something else without it.
    Talent(TalentPick),
    Glyph,
    Scan,
    SelectCourier,
    SelectHero,
    CycleSelected,
    CycleSelectedPrev,
    /// One of the ten groups, counted from zero.
    Group(u8),
    SelectAll {
        with_hero: bool,
    },
    /// Another hero of one's side, by its place among them.
    SelectAlly(u8),
    Courier(crate::api::CourierCommand),
    /// Move the camera left, right, up or down, counted from zero.
    Pan(u8),
    /// Bring the camera one step nearer, or take it one away.
    Zoom {
        is_nearer: bool,
    },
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
        "SelectAll" => Some(SelectAll { with_hero: true }),
        "SelectAllOthers" => Some(SelectAll { with_hero: false }),
        "CourierDeliver" => Some(Courier(crate::api::CourierCommand::Deliver)),
        "CourierBurst" | "CourierHaste" => Some(Courier(crate::api::CourierCommand::SpeedBurst)),
        "CourierShield" => Some(Courier(crate::api::CourierCommand::Shield)),
        "CameraLeft" => Some(Pan(0)),
        "CameraRight" => Some(Pan(1)),
        "CameraUp" => Some(Pan(2)),
        "CameraDown" => Some(Pan(3)),
        "CameraZoomIn" => Some(Zoom { is_nearer: true }),
        "CameraZoomOut" => Some(Zoom { is_nearer: false }),
        "ActivateGlyph" => Some(Glyph),
        "ActivateRadar" | "ActivateScan" => Some(Scan),
        "HeroAttack" => Some(Attack),
        "HeroMove" => Some(Move),
        "HeroMoveDirection" => Some(MoveDirection),
        "HeroPatrol" => Some(Patrol),
        "HeroHold" => Some(Hold),
        "HeroStop" => Some(Stop),
        "LearnAbilities" => Some(Learn),
        "TalentTree" | "LearnStats" => Some(TalentTree),
        "TalentUpgradeStatLeft" => Some(Talent(TalentPick::Left)),
        "TalentUpgradeStatRight" => Some(Talent(TalentPick::Right)),
        "TalentUpgradeAttribute" => Some(Talent(TalentPick::Attributes)),
        "ScoreboardToggle" => Some(Scoreboard),
        "ShopToggle" => Some(ShopToggle),
        "PurchaseQuickbuy" => Some(PurchaseQuickbuy),
        "PurchaseSticky" => Some(PurchaseSticky),
        "ChatTeam" | "ChatTeam2" => Some(TeamChat),
        "ChatGlobal" | "ChatGlobal2" => Some(AllChat),
        "SpectatorScoreboard" => Some(Playback(PlaybackKey::Scoreboard)),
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
        _ if name.starts_with("ControlGroup") => numbered(name, "ControlGroup", 10).map(Group),
        _ if name.starts_with("SelectAlly") => numbered(name, "SelectAlly", 5).map(SelectAlly),
        _ => {
            let name = name
                .strip_suffix("Alternate2")
                .or_else(|| name.strip_suffix("Alternate"))
                .unwrap_or(name);
            let (binder, mode): (&str, fn(AbilityKeybind) -> Hotkey) =
                if let Some(key) = name.strip_suffix("AutoCast") {
                    (key.strip_suffix("Quick").unwrap_or(key), Alternate)
                } else if let Some(key) = name.strip_suffix("QuickCast") {
                    (key, Quick)
                } else {
                    (name, Cast)
                };
            AbilityKeybind::from_binder(binder).map(mode)
        }
    }
}

/// The place, counted from zero, that a name such as `ControlGroup1` ends with.
fn numbered(name: &str, stem: &str, count: u8) -> Option<u8> {
    let number = name.strip_prefix(stem)?.parse::<u8>().ok()?;
    (1..=count).contains(&number).then(|| number - 1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    bindings: BTreeMap<Chord, Hotkey>,
    playback: BTreeMap<Chord, PlaybackKey>,
    talents: BTreeMap<Chord, TalentPick>,
    extra_actions: BTreeMap<String, Chord>,
    default_bindings: BTreeMap<Chord, Hotkey>,
    default_playback: BTreeMap<Chord, PlaybackKey>,
    default_talents: BTreeMap<Chord, TalentPick>,
    default_extra_actions: BTreeMap<String, Chord>,
}

impl Default for Keys {
    fn default() -> Self {
        Self {
            bindings: BTreeMap::new(),
            playback: BTreeMap::new(),
            talents: BTreeMap::new(),
            extra_actions: BTreeMap::new(),
            default_bindings: BTreeMap::new(),
            default_playback: BTreeMap::new(),
            default_talents: BTreeMap::new(),
            default_extra_actions: BTreeMap::new(),
        }
        .with_playback_defaults()
    }
}

/// Which of two intents keeps a chord that a template gives to both. The stock templates put the
/// scroll on the key of an ability or of the scoreboard, items on ALT with an ability's key, and
/// items on the number of a group.
fn precedence(key: Hotkey) -> u8 {
    match key {
        Hotkey::Alternate(AbilityKeybind::Item(_)) => 0,
        Hotkey::Alternate(_) => 1,
        Hotkey::Group(_) => 2,
        Hotkey::Cast(AbilityKeybind::Item(_)) | Hotkey::Quick(AbilityKeybind::Item(_)) => 3,
        _ => 4,
    }
}

fn bind(keys: &mut BTreeMap<Chord, Hotkey>, chord: Chord, intent: Hotkey) -> Result<(), KeyError> {
    match keys.get(&chord) {
        Some(&bound) if bound == intent || precedence(bound) > precedence(intent) => {}
        Some(&bound) if precedence(bound) == precedence(intent) => return Err(KeyError::Conflict),
        _ => drop(keys.insert(chord, intent)),
    }
    Ok(())
}

impl Keys {
    /// Load a named template (or `keymap.default_template` when `None`) from a
    /// cooked Pack v8 `DefaultKeymap`.
    pub fn from_keymap(keymap: &DefaultKeymap, template: Option<&str>) -> Result<Self, KeyError> {
        let name = template.unwrap_or(&keymap.default_template);
        let preset = keymap.template(name).ok_or(KeyError::Template)?;
        let mut keys = BTreeMap::new();
        let mut playback = BTreeMap::new();
        let mut talents = BTreeMap::new();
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
            } else if let Hotkey::Talent(pick) = intent {
                talents.insert(chord, pick);
            } else {
                bind(&mut keys, chord, intent)?;
            }
        }
        for (&chord, &pb) in &playback {
            keys.entry(chord).or_insert(Hotkey::Playback(pb));
        }
        let default_bindings = keys.clone();
        let default_playback = playback.clone();
        let default_talents = talents.clone();
        let default_extra_actions = extra_actions.clone();
        Ok(Self {
            bindings: keys,
            playback,
            talents,
            extra_actions,
            default_bindings,
            default_playback,
            default_talents,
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
        for (arrow, way) in [
            ("LEFTARROW", 0),
            ("RIGHTARROW", 1),
            ("UPARROW", 2),
            ("DOWNARROW", 3),
        ] {
            bind(arrow, Hotkey::Pan(way));
        }
        bind("TAB", Hotkey::CycleSelected);
        bind("`", Hotkey::Scoreboard);
        bind("`", Hotkey::Playback(PlaybackKey::Scoreboard));
        bind("ESCAPE", Hotkey::Cancel);
        bind("F9", Hotkey::Pause);
        bind("HOME", Hotkey::Playback(PlaybackKey::CenterHero));
        bind("SPACE", Hotkey::Playback(PlaybackKey::TogglePause));
        bind("[", Hotkey::Playback(PlaybackKey::Slower));
        bind("MINUS", Hotkey::Playback(PlaybackKey::Slower));
        bind("]", Hotkey::Playback(PlaybackKey::Faster));
        bind("EQUALS", Hotkey::Playback(PlaybackKey::Faster));
        bind("SHIFT+LEFT", Hotkey::Playback(PlaybackKey::SeekBack));
        bind("SHIFT+LEFTARROW", Hotkey::Playback(PlaybackKey::SeekBack));
        bind("SHIFT+RIGHT", Hotkey::Playback(PlaybackKey::SeekForward));
        bind(
            "SHIFT+RIGHTARROW",
            Hotkey::Playback(PlaybackKey::SeekForward),
        );
        bind("MWHEELUP", Hotkey::Zoom { is_nearer: true });
        bind("MWHEELDOWN", Hotkey::Zoom { is_nearer: false });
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
        self.default_extra_actions = self.extra_actions.clone();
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
        if let Hotkey::Talent(pick) = target {
            let mut bound = self.talents.iter();
            return bound.find_map(|(&chord, &entry)| (entry == pick).then_some(chord));
        }
        self.bindings
            .iter()
            .find(|&(_, &hk)| hk == target)
            .map(|(&chord, _)| chord)
    }

    /// The chord shown on the button of `place`: the one that casts it, or casts it quickly.
    #[must_use]
    pub fn chord_for_cast(&self, place: AbilityKeybind) -> Option<Chord> {
        let bound = |wanted| {
            let mut bindings = self.bindings.iter();
            bindings.find_map(|(&chord, &key)| (key == wanted).then_some(chord))
        };
        bound(Hotkey::Cast(place)).or_else(|| bound(Hotkey::Quick(place)))
    }

    /// Take `target` off its chord, and what ALT and that chord were derived to do with it.
    fn release(&mut self, target: Hotkey) {
        if let Hotkey::Cast(place) | Hotkey::Quick(place) = target {
            let derived = self
                .bindings
                .iter()
                .filter(|&(_, &key)| key == target)
                .filter_map(|(chord, _)| chord.with_alt())
                .collect::<Vec<_>>();
            self.bindings
                .retain(|chord, key| *key != Hotkey::Alternate(place) || !derived.contains(chord));
        }
        self.bindings.retain(|_, key| *key != target);
    }

    /// Rebind a stock Panorama bind action to `chord`, replacing any prior chord for that action
    /// and clearing any conflicting owner of `chord`. A player, a watcher and the open talent tree
    /// have keys of their own each, so that they may share a chord.
    pub fn rebind_action(&mut self, name: &str, chord: Chord) -> Result<Hotkey, KeyError> {
        let target = action(name).ok_or(KeyError::Syntax)?;
        if let Hotkey::Playback(pb) = target {
            self.playback.retain(|_, entry| *entry != pb);
            self.playback.insert(chord, pb);
            self.bindings.retain(|at, key| {
                *key != target && (*at != chord || !matches!(key, Hotkey::Playback(_)))
            });
            self.bindings.entry(chord).or_insert(target);
        } else if let Hotkey::Talent(pick) = target {
            self.talents.retain(|_, entry| *entry != pick);
            self.talents.insert(chord, pick);
        } else {
            self.release(target);
            if let Some(&owner @ (Hotkey::Cast(_) | Hotkey::Quick(_))) = self.bindings.get(&chord) {
                self.release(owner);
            }
            self.bindings.insert(chord, target);
            if let Hotkey::Cast(place) | Hotkey::Quick(place) = target
                && let Some(chord) = chord.with_alt()
            {
                let alternate = Hotkey::Alternate(place);
                self.bindings.entry(chord).or_insert(alternate);
            }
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
        let before_talents = self.talents.len();
        self.release(target);
        if let Hotkey::Playback(pb) = target {
            self.playback.retain(|_, entry| *entry != pb);
        }
        if let Hotkey::Talent(pick) = target {
            self.talents.retain(|_, entry| *entry != pick);
        }
        self.bindings.len() != before_bindings
            || self.playback.len() != before_playback
            || self.talents.len() != before_talents
    }

    /// Restore the cooked `DefaultKeymap` + default playback bindings loaded at startup.
    pub fn reset_defaults(&mut self) {
        self.bindings = self.default_bindings.clone();
        self.playback = self.default_playback.clone();
        self.talents = self.default_talents.clone();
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

    /// What a key of a group, or the one that steps, does with CTRL or SHIFT held. A chord that is
    /// bound itself does what it is bound to.
    pub(crate) fn squad_command(&self, chord: Chord) -> Option<SquadCommand> {
        let bound = self.lookup(chord).is_some();
        let (ctrl, shift) = (chord.ctrl, chord.shift);
        let bare = Chord {
            ctrl: false,
            shift: false,
            ..chord
        };
        if bound && bare != chord {
            return None;
        }
        match self.lookup(bare)? {
            Hotkey::Group(number) => Some(SquadCommand::Group(
                number,
                match (ctrl, shift) {
                    (_, true) => GroupAct::Add,
                    (true, false) => GroupAct::Assign,
                    (false, false) => GroupAct::Select,
                },
            )),
            Hotkey::CycleSelected if ctrl => Some(SquadCommand::StepBack),
            _ => None,
        }
    }

    pub fn lookup(&self, chord: Chord) -> Option<Hotkey> {
        self.bindings.get(&chord).copied()
    }

    /// Which way a key moves the camera, whatever is held with it.
    pub fn pan_of_code(&self, code: &str) -> Option<u8> {
        self.bindings.iter().find_map(|(chord, key)| match key {
            Hotkey::Pan(way) if chord.is_of_code(code) => Some(*way),
            _ => None,
        })
    }

    /// What a key learns while the talent tree is open.
    pub fn lookup_talent(&self, chord: Chord) -> Option<TalentPick> {
        self.talents.get(&chord).copied()
    }

    pub fn lookup_playback(&self, chord: Chord) -> Option<PlaybackKey> {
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
        assert_eq!(alt_x.display(), "ALT-X");
        keys.rebind_action("HeroAttack", alt_x).unwrap();
        assert_eq!(keys.chord_for_action("HeroAttack"), Some(alt_x));
        assert_eq!(keys.lookup("A".parse().unwrap()), None);
        assert_eq!(keys.lookup(alt_x), Some(Hotkey::Attack));

        // Rebinding ShopToggle onto S replaces HeroStop cleanly (zero conflict).
        let key_s = Chord::from_w3c_code("KeyS", false, false, false).unwrap();
        keys.rebind_action("ShopToggle", key_s).unwrap();
        assert_eq!(keys.lookup(key_s), Some(Hotkey::ShopToggle));
        assert_eq!(keys.chord_for_action("HeroStop"), None);

        // What moves the camera, and what a watcher does, gives way like all else.
        let free = Chord::from_w3c_code("F7", false, false, false).unwrap();
        for name in ["CameraLeft", "CameraRight", "HeroAttack"] {
            keys.rebind_action(name, free).unwrap();
        }
        assert_eq!(keys.chord_for_action("CameraLeft"), None);
        assert_eq!(keys.chord_for_action("CameraRight"), None);
        assert_eq!(keys.lookup(free), Some(Hotkey::Attack));
        for name in ["SpectatorScoreboard", "SpectatorPause"] {
            keys.rebind_action(name, free).unwrap();
        }
        assert_eq!(keys.chord_for_action("SpectatorScoreboard"), None);
        assert_eq!(keys.lookup_playback(free), Some(PlaybackKey::TogglePause));
        // A player and a watcher have keys of their own.
        assert_eq!(keys.lookup(free), Some(Hotkey::Attack));
        assert_eq!(
            keys.chord_for_action("ScoreboardToggle").unwrap().display(),
            "`"
        );

        // Reset restores cooked DefaultKeymap baseline.
        keys.reset_defaults();
        assert_eq!(keys.chord_for_action("HeroAttack").unwrap().display(), "A");
        assert_eq!(keys.chord_for_action("HeroStop").unwrap().display(), "S");
        assert_eq!(keys.chord_for_action("ShopToggle").unwrap().display(), "B");
    }

    #[test]
    fn replay_seek_defaults_require_shift_leaving_bare_arrows_for_camera_pan() {
        let keys = Keys::default().with_playback_defaults();
        let bare_left = Chord::from_w3c_code("ArrowLeft", false, false, false).unwrap();
        let bare_right = Chord::from_w3c_code("ArrowRight", false, false, false).unwrap();
        let shift_left = Chord::from_w3c_code("ArrowLeft", false, false, true).unwrap();
        let shift_right = Chord::from_w3c_code("ArrowRight", false, false, true).unwrap();
        assert_eq!(keys.lookup_playback(bare_left), None);
        assert_eq!(keys.lookup_playback(bare_right), None);
        assert_eq!(
            keys.lookup_playback(shift_left),
            Some(PlaybackKey::SeekBack)
        );
        assert_eq!(
            keys.lookup_playback(shift_right),
            Some(PlaybackKey::SeekForward)
        );
    }
}
