//! The screens of the menu as a player opens them, each where build 7029 was filmed in 1080p.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec, PointerGesture,
    PointerStep,
};
use crate::hero_card;
use dotaoss_proto::HeroId;
use std::path::Path;

/// The heroes whose pages are shown, by the keys their pack is asked for.
pub const SHOWN_HEROES: [&str; 4] = [
    "npc_dota_hero_axe",
    "npc_dota_hero_bane",
    "npc_dota_hero_alchemist",
    "npc_dota_hero_batrider",
];

const VIEWPORT: [u32; 2] = [1920, 1080];
const MILLISECOND: u64 = 1_000_000;

/// What the hand does next.
#[derive(Clone, Copy)]
pub enum Step {
    /// Points at the card of a hero and waits so many milliseconds.
    PointAtCard(HeroId, u64),
    /// Points at a panel and waits so many milliseconds.
    PointAt(&'static [&'static str], u64),
    /// Holds the button down on a panel for so many milliseconds.
    Hold(&'static [&'static str], u64),
    Click(&'static [&'static str]),
    /// Clicks and waits so many milliseconds.
    ClickAndWait(&'static [&'static str], u64),
    ClickCard(HeroId),
    /// Points where nothing is.
    Leave(u64),
}

/// The screen the hand starts from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Dashboard,
    Draft,
}

pub struct MenuStage {
    pub id: &'static str,
    pub start: Start,
    pub steps: &'static [Step],
}

use Step::{Click, ClickAndWait, ClickCard, Hold, Leave, PointAt, PointAtCard};

/// The last page goes before the next one comes, which can be clicked half a second later.
const HEROES: Step = ClickAndWait(&["TopBarHeroes"], 500);
const TO_HERO: Step = Leave(500);
const SETTINGS_GEAR: [&str; 1] = ["DOTASettingsRebornButton"];
const OPEN_SETTINGS: Step = Click(&SETTINGS_GEAR);
/// Two of its panels are named `CloseButton`. The one that closes it comes first.
const CLOSE_SETTINGS: [&str; 2] = ["@first:PopupSettingsReborn", "@first:Button"];
const ABOUT: Step = Click(&["HeroesSecondaryNav", "HeroesAbout"]);

pub const MENU_STAGES: [MenuStage; 17] = [
    MenuStage {
        id: "lobbies",
        start: Start::Dashboard,
        steps: &[Click(&["TopBarCollection"]), Leave(500)],
    },
    MenuStage {
        id: "ladder",
        start: Start::Dashboard,
        steps: &[Click(&["TopBarLearn"]), Leave(500)],
    },
    MenuStage {
        id: "heroes",
        start: Start::Dashboard,
        steps: &[HEROES, Leave(400)],
    },
    MenuStage {
        id: "heroes_filtered",
        start: Start::Dashboard,
        steps: &[
            HEROES,
            Click(&["HeroGrid", "CarryButton"]),
            Click(&["HeroGrid", "Complexity1Button"]),
            Click(&["HeroGrid", "MeleeButton"]),
            Leave(400),
        ],
    },
    MenuStage {
        id: "heroes_pointed",
        start: Start::Dashboard,
        steps: &[HEROES, PointAtCard(HeroId::AXE, 700)],
    },
    MenuStage {
        id: "draft_pointed",
        start: Start::Draft,
        steps: &[PointAtCard(HeroId::ALCHEMIST, 700)],
    },
    MenuStage {
        id: "loadout_axe",
        start: Start::Dashboard,
        steps: &[HEROES, ClickCard(HeroId::AXE), Leave(6_000)],
    },
    MenuStage {
        id: "loadout_bane_enters",
        start: Start::Dashboard,
        steps: &[HEROES, ClickCard(HeroId::BANE), Leave(600)],
    },
    MenuStage {
        id: "loadout_bane",
        start: Start::Dashboard,
        steps: &[HEROES, ClickCard(HeroId::BANE), Leave(6_000)],
    },
    MenuStage {
        id: "loadout_batrider",
        start: Start::Dashboard,
        steps: &[HEROES, ClickCard(HeroId::BATRIDER), Leave(6_000)],
    },
    MenuStage {
        id: "about_batrider",
        start: Start::Dashboard,
        steps: &[
            HEROES,
            ClickCard(HeroId::BATRIDER),
            TO_HERO,
            ABOUT,
            Leave(3_000),
        ],
    },
    MenuStage {
        id: "about_axe",
        start: Start::Dashboard,
        steps: &[HEROES, ClickCard(HeroId::AXE), TO_HERO, ABOUT, Leave(3_000)],
    },
    MenuStage {
        id: "settings_begin_to_close",
        start: Start::Dashboard,
        steps: &[
            OPEN_SETTINGS,
            Leave(1_000),
            ClickAndWait(&CLOSE_SETTINGS, 50),
        ],
    },
    MenuStage {
        id: "settings_nearly_closed",
        start: Start::Dashboard,
        steps: &[
            OPEN_SETTINGS,
            Leave(1_000),
            ClickAndWait(&CLOSE_SETTINGS, 150),
        ],
    },
    MenuStage {
        id: "settings_gear",
        start: Start::Dashboard,
        steps: &[Leave(400)],
    },
    MenuStage {
        id: "settings_gear_pointed",
        start: Start::Dashboard,
        steps: &[PointAt(&SETTINGS_GEAR, 600)],
    },
    MenuStage {
        id: "settings_gear_pressed",
        start: Start::Dashboard,
        steps: &[Hold(&SETTINGS_GEAR, 600)],
    },
];

impl MenuStage {
    #[must_use]
    pub fn spec(&self, pack: &Path) -> FrameSpec {
        FrameSpec {
            id: format!("menu_{}", self.id),
            scene: match self.start {
                Start::Dashboard => CaptureScene::Dashboard {
                    open_play: false,
                    show_recordings: false,
                    popup_blur: false,
                },
                Start::Draft => CaptureScene::HeroPick {
                    captains_mode: false,
                },
            },
            replay_path: None,
            replay_bytes: None,
            pack_dir: pack.to_path_buf(),
            tick: 0,
            play_from_tick: None,
            fraction_q16: 0,
            perspective: CapturePerspective::Spectator,
            viewport: VIEWPORT,
            camera: CameraTarget::KeepInitial,
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: self.steps.iter().flat_map(|step| step.pointer()).collect(),
            batching: CaptureBatching::Indirect,
        }
    }
}

impl Step {
    fn pointer(&self) -> Vec<PointerStep> {
        let click = |path: &[&str], wait| {
            [
                (PointerGesture::Move, 100),
                (PointerGesture::Down, 50),
                (PointerGesture::Up, wait),
            ]
            .map(|(gesture, wait)| PointerStep::panel_gesture(path, gesture, wait * MILLISECOND))
            .to_vec()
        };
        match *self {
            Self::PointAtCard(hero, wait) => {
                let path = ["HeroGrid", &hero_card(hero)];
                vec![PointerStep::hover_panel(&path, wait * MILLISECOND)]
            }
            Self::PointAt(path, wait) => vec![PointerStep::hover_panel(path, wait * MILLISECOND)],
            Self::Hold(path, wait) => [(PointerGesture::Move, 100), (PointerGesture::Down, wait)]
                .map(|(gesture, wait)| {
                    PointerStep::panel_gesture(path, gesture, wait * MILLISECOND)
                })
                .to_vec(),
            Self::Click(path) => click(path, 300),
            Self::ClickAndWait(path, wait) => click(path, wait),
            Self::ClickCard(hero) => click(&["HeroGrid", &hero_card(hero)], 300),
            Self::Leave(wait) => vec![PointerStep::move_pixel([960, 1070], wait * MILLISECOND)],
        }
    }
}
