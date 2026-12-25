//! What the settings hold, which of them do something here, and what they say to the rest.
//!
//! The values to begin with are those that a fresh client of build 7029 has in force. For some that is
//! not what its script declares.
use gemdota2_engine::api::{
    CastPreferences, Chord, Duration, HeroMark, HeroMarks, OnAlly, OrderRules, SquadRules,
    UnitSpeech, action_hotkey,
};
use gemdota2_ui::menu::Amount;
use std::collections::BTreeMap;

/// The settings that change something here, beside those of keys. The screen has the others as well,
/// and keeps them out of sight.
const WITH_EFFECT: [&str; 46] = [
    "AutoCursorScaleButton",
    "DefaultAbilityQuickcastCheckBox",
    "DefaultItemQuickcastCheckBox",
    "DisplayModeDropDown",
    "VSyncToggle",
    "chat_sound",
    "cl_cursor_scale",
    "cl_dota_alt_unit_movetodirection",
    "dota_ability_quick_cast",
    "dota_ability_self_cast_timeout",
    "dota_alt_shows_neutral_spawn_boxes",
    "dota_alt_shows_tower_attack_range",
    "dota_camera_disable_zoom",
    "dota_camera_edgemove",
    "dota_camera_hold_select_to_follow",
    "dota_camera_speed",
    "dota_continue_click_movement_after_cast_cancel",
    "dota_courier_autodeliver",
    "dota_force_right_click_attack",
    "dota_hud_colorblind",
    "dota_hud_disable_damage_numbers",
    "dota_hud_extra_large_minimap",
    "dota_item_double_tap_self_cast",
    "dota_minimap_background_option",
    "dota_minimap_hero_size",
    "dota_minimap_misclick_time",
    "dota_minimap_position_option",
    "dota_minimap_primary_option",
    "dota_minimap_secondary_option",
    "dota_player_add_summoned_to_selection",
    "dota_player_channels_require_stop",
    "dota_player_interaction_channels_require_stop",
    "dota_player_multipler_orders",
    "dota_player_teleport_requires_halt",
    "dota_quickcast_onkeydown",
    "dota_reset_camera_on_spawn",
    "dota_selection_groups",
    "dota_settings_quick_move",
    "dota_settings_quick_target_attack",
    "dota_shop_search_autofocus",
    "dota_smart_doubletap",
    "dota_speech_level",
    "snd_gamevoicevolume",
    "snd_gamevolume",
    "snd_musicvolume",
    "volume",
];

/// The choices that change nothing here of settings that do: names in place of heroes on the minimap,
/// which the game writes with a font that is not one of its screens, and the other ways to fill the
/// screen, which are the same window without a frame.
pub(crate) const IDLE_CHOICES: [(&str, &str); 4] = [
    ("DisplayModeDropDown", "no_border"),
    ("DisplayModeDropDown", "fullscreen"),
    ("dota_minimap_primary_option", "4"),
    ("dota_minimap_secondary_option", "4"),
];

/// How a fresh client fills the screen: a window without a frame over all of it, which the game calls
/// friendly to the desktop.
pub(crate) const FULLSCREEN: &str = "coop_fullscreen";

/// The settings of a window of one's own, which a page in a browser has not.
pub(crate) const OF_THE_WINDOW: [&str; 1] = ["DisplayModeDropDown"];

/// The keys that move the camera: left, right, up and down.
pub(crate) const PAN_ACTIONS: [&str; 4] = ["CameraLeft", "CameraRight", "CameraUp", "CameraDown"];

/// Whether a setting, or a key by the name it is bound under, does something here.
#[must_use]
pub fn has_effect(name: &str) -> bool {
    WITH_EFFECT.contains(&name) || PAN_ACTIONS.contains(&name) || action_hotkey(name).is_some()
}

/// How the minimap is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MinimapLooks {
    pub on_right: bool,
    pub is_large: bool,
    pub has_picture: bool,
    /// Whether the picture is the one that looks like the ground.
    pub is_realistic: bool,
    /// After the pointer came to it, for so long it takes no order to move.
    pub deaf_for: Duration,
}

/// The values of the settings that are offered, but for those that the camera, the sound and the keys
/// hold themselves.
#[derive(Clone, Debug)]
pub(crate) struct SettingsStore {
    pub bools: BTreeMap<String, bool>,
    pub choices: BTreeMap<String, String>,
    pub sliders: BTreeMap<String, Amount>,
    pub dropdowns: BTreeMap<String, String>,
    pub custom_keys: BTreeMap<String, Option<Chord>>,
}

impl Default for SettingsStore {
    fn default() -> Self {
        let mut store = Self {
            bools: BTreeMap::new(),
            choices: BTreeMap::new(),
            sliders: BTreeMap::new(),
            dropdowns: BTreeMap::new(),
            custom_keys: BTreeMap::new(),
        };
        store.reset_hotkeys();
        store.reset_options();
        store.reset_video();
        store.reset_audio();
        store
    }
}

impl SettingsStore {
    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.bools.insert(key.to_owned(), value);
    }

    pub fn set_choice(&mut self, key: &str, value: &str) {
        self.choices.insert(key.to_owned(), value.to_owned());
    }

    pub fn set_slider(&mut self, key: &str, millis: i32) {
        self.sliders
            .insert(key.to_owned(), Amount::from_millis(millis));
    }

    pub fn set_dropdown(&mut self, key: &str, value: &str) {
        self.dropdowns.insert(key.to_owned(), value.to_owned());
    }

    pub fn reset_hotkeys(&mut self) {
        self.set_bool("dota_quickcast_onkeydown", true);
        self.set_bool("DefaultAbilityQuickcastCheckBox", false);
        self.set_bool("DefaultItemQuickcastCheckBox", false);
        self.set_bool("LegacyKeysCheckBox", false);
        self.set_bool("AllowGuiKeyToBindCheckbox", false);
        self.set_bool("ButtonCodeIsScanCodeCheckbox", true);
        self.set_bool("MirrorSpectatorButton", true);
        self.set_choice("hotkey_unit", "#dota_settings_abilitybar_default");
        self.set_choice("cast", "#dota_settings_cast");
        self.set_choice("itemcast", "#dota_settings_cast");
        self.custom_keys.clear();
    }

    fn reset_options(&mut self) {
        for (k, v) in [
            ("dota_player_add_summoned_to_selection", false),
            ("dota_player_multipler_orders", false),
            ("dota_selection_groups", true),
            ("dota_player_teleport_requires_halt", true),
            ("dota_player_channels_require_stop", false),
            ("dota_player_interaction_channels_require_stop", false),
            ("dota_ability_quick_cast", true),
            ("dota_item_double_tap_self_cast", true),
            ("dota_smart_doubletap", true),
            ("dota_settings_quick_target_attack", false),
            ("dota_settings_quick_move", false),
            ("dota_continue_click_movement_after_cast_cancel", true),
            ("cl_dota_alt_unit_movetodirection", false),
            ("dota_hud_extra_large_minimap", false),
            ("dota_reset_camera_on_spawn", true),
            ("dota_shop_search_autofocus", false),
            ("dota_courier_autodeliver", true),
            ("dota_hud_disable_damage_numbers", false),
            ("dota_hud_colorblind", false),
            ("dota_alt_shows_neutral_spawn_boxes", true),
            ("dota_alt_shows_tower_attack_range", true),
            ("AutoCursorScaleButton", true),
        ] {
            self.set_bool(k, v);
        }
        self.set_choice("dota_force_right_click_attack", "0");
        self.set_choice("dota_minimap_primary_option", "1");
        self.set_choice("dota_minimap_secondary_option", "0");
        self.set_choice("dota_minimap_background_option", "1");
        self.set_choice("dota_minimap_position_option", "1");
        self.set_slider("dota_ability_self_cast_timeout", 600);
        self.set_slider("dota_minimap_hero_size", 600_000);
        self.set_slider("dota_minimap_misclick_time", 200);
        self.set_slider("cl_cursor_scale", 1000);
    }

    pub fn reset_video(&mut self) {
        self.set_dropdown("DisplayModeDropDown", FULLSCREEN);
    }

    pub fn reset_audio(&mut self) {
        self.set_bool("chat_sound", false);
        self.set_choice("dota_speech_level", "2");
    }
}
impl SettingsStore {
    pub fn on(&self, name: &str) -> bool {
        self.bools.get(name) == Some(&true)
    }

    fn choice(&self, name: &str) -> Option<&str> {
        self.choices.get(name).map(String::as_str)
    }

    /// A slider that counts in seconds.
    fn seconds(&self, name: &str) -> Duration {
        let millis = self.sliders.get(name).map_or(0, |amount| amount.millis());
        Duration::from_nanos(millis.max(0) as u64 * 1_000_000)
    }

    pub fn cast_preferences(&self) -> CastPreferences {
        CastPreferences {
            quick_abilities: self.on("DefaultAbilityQuickcastCheckBox"),
            quick_items: self.on("DefaultItemQuickcastCheckBox"),
            double_tap_abilities: self.on("dota_ability_quick_cast"),
            double_tap_items: self.on("dota_item_double_tap_self_cast"),
            alt_double_tap: self.on("dota_smart_doubletap"),
            double_tap: self.seconds("dota_ability_self_cast_timeout"),
            quick_on_press: self.on("dota_quickcast_onkeydown"),
            quick_attack: self.on("dota_settings_quick_target_attack"),
            quick_move: self.on("dota_settings_quick_move"),
            alt_moves_straight: self.on("cl_dota_alt_unit_movetodirection"),
            moves_after_cancel: self.on("dota_continue_click_movement_after_cast_cancel"),
            on_ally: self.on_ally(),
        }
    }

    pub fn order_rules(&self) -> OrderRules {
        OrderRules {
            squad: SquadRules {
                by_kind: self.on("dota_selection_groups"),
                adds_summoned: self.on("dota_player_add_summoned_to_selection"),
            },
            keeps_teleport: self.on("dota_player_teleport_requires_halt"),
            keeps_channel: self.on("dota_player_channels_require_stop"),
            keeps_interaction: self.on("dota_player_interaction_channels_require_stop"),
        }
    }

    pub fn unit_speech(&self) -> UnitSpeech {
        match self.choice("dota_speech_level") {
            Some("0") => UnitSpeech::Nothing,
            Some("1") => UnitSpeech::OfEvents,
            _ => UnitSpeech::All,
        }
    }

    fn on_ally(&self) -> OnAlly {
        match self.choice("dota_force_right_click_attack") {
            Some("1") => OnAlly::Attack,
            Some("2") => OnAlly::Deny,
            _ => OnAlly::Follow,
        }
    }

    pub fn hero_marks(&self) -> HeroMarks {
        let mark = |option: &str| match self.choice(option) {
            Some("0") => HeroMark::FaceWithArrow,
            Some("2") => HeroMark::ArrowOfTeam,
            Some("3") => HeroMark::Face,
            _ => HeroMark::ArrowOfPlayer,
        };
        let size = self.sliders.get("dota_minimap_hero_size");
        HeroMarks {
            usual: mark("dota_minimap_primary_option"),
            alternate: mark("dota_minimap_secondary_option"),
            size: size.map_or(0, |size| size.millis() / 1_000),
        }
    }

    pub fn minimap(&self) -> MinimapLooks {
        MinimapLooks {
            on_right: self.choice("dota_minimap_position_option") == Some("1"),
            is_large: self.on("dota_hud_extra_large_minimap"),
            has_picture: self.choice("dota_minimap_background_option") != Some("0"),
            is_realistic: self.choice("dota_minimap_background_option") == Some("2"),
            deaf_for: self.seconds("dota_minimap_misclick_time"),
        }
    }
}
