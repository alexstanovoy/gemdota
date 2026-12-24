//! The HUD of the hero demo with what a hand opens there: the pictures of build 7029 that show the
//! picker, the neutral items, and what is told of a hero.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec, PointerGesture,
    PointerStep,
};
use dotaoss_proto::HeroId;
use std::path::Path;

const VIEWPORT: [u32; 2] = [1920, 1080];
/// A panel has opened by then, and a tooltip is there.
const SETTLED: u64 = 500_000_000;
/// A place in the world beside the hero, for a spell.
const GROUND: [u32; 2] = [1100, 400];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoStage {
    /// The heroes to pick from.
    Picker,
    /// All neutral items, with what is told of one.
    Neutrals,
    /// The tooltip of the frame that waits for a spell of Invoker.
    EmptySlot,
    /// What Aghanim's items do for Huskar.
    Aghanim,
    /// What is told of the Madstone that is gathered.
    Madstone,
    /// The shop with the tree of an item and the stash, beside a hero of the last level.
    ItemTree,
    /// The ring around the charges of Sniper, one of which is on its way back.
    ChargeRing,
}

impl DemoStage {
    pub const ALL: [Self; 7] = [
        Self::Picker,
        Self::Neutrals,
        Self::EmptySlot,
        Self::Aghanim,
        Self::Madstone,
        Self::ItemTree,
        Self::ChargeRing,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Picker => "demo_picker",
            Self::Neutrals => "demo_neutrals",
            Self::EmptySlot => "demo_empty_slot",
            Self::Aghanim => "demo_aghanim",
            Self::Madstone => "demo_madstone",
            Self::ItemTree => "demo_item_tree",
            Self::ChargeRing => "demo_charge_ring",
        }
    }

    /// The panels to click one after the other, and the one to rest on.
    const fn hand(self) -> (&'static [&'static [&'static str]], &'static [&'static str]) {
        match self {
            Self::Picker => (
                &[&["HudHeroDemoRoot", "SpawnHeroButton"]],
                &["HudHeroDemoRoot", "HeroSearchTextEntry"],
            ),
            Self::Neutrals => (
                &[
                    &["quickbuy", "ShopButton"],
                    &["shop", "GridNeutralsTab"],
                    &["shop", "ViewAllButton"],
                ],
                &["shop", "GridNeutralItems", "@first:DOTAShopItem"],
            ),
            Self::EmptySlot => (&[], &["abilities", "Ability3", "AbilityButton"]),
            Self::Aghanim => (&[], &["@first:DOTAAghsStatusDisplay"]),
            Self::Madstone => (&[], &["inventory_neutral_madstone_holder"]),
            Self::ItemTree => (
                &[
                    &["HudHeroDemoRoot", "LevelMaxSelectedHeroesButton"],
                    &["quickbuy", "ShopButton"],
                    &["shop", "GridUpgradesTab"],
                    &["shop", "GridUpgradeItems", "@first:DOTAShopItem"],
                ],
                &["shop", "SearchTextEntry"],
            ),
            Self::ChargeRing => (
                &[
                    &["HudHeroDemoRoot", "LevelMaxSelectedHeroesButton"],
                    &["abilities", "Ability0", "AbilityButton"],
                ],
                &["quickbuy", "ShopButton"],
            ),
        }
    }

    #[must_use]
    pub fn spec(self, pack: &Path) -> FrameSpec {
        let hero = match self {
            Self::EmptySlot => HeroId::INVOKER,
            Self::Aghanim => HeroId::HUSKAR,
            Self::ChargeRing => HeroId::SNIPER,
            _ => HeroId::AXE,
        };
        let (clicks, rest) = self.hand();
        let press = |&path: &&[&str]| {
            let down = PointerStep::panel_gesture(path, PointerGesture::Down, 0);
            [
                down,
                PointerStep::panel_gesture(path, PointerGesture::Up, SETTLED),
            ]
        };
        let mut pointer_steps: Vec<_> = clicks.iter().flat_map(press).collect();
        if self == Self::ChargeRing {
            pointer_steps.extend([
                PointerStep::pixel_gesture(GROUND, PointerGesture::Down, 0),
                PointerStep::pixel_gesture(GROUND, PointerGesture::Up, 0),
            ]);
            pointer_steps.extend([(); 60].map(|()| PointerStep::move_pixel(GROUND, SETTLED)));
        }
        pointer_steps.push(PointerStep::hover_panel(rest, SETTLED));
        FrameSpec {
            id: self.id().to_owned(),
            scene: CaptureScene::HeroDemo {
                hero_id: hero.0,
                steps: 6,
            },
            replay_path: None,
            replay_bytes: None,
            pack_dir: pack.to_path_buf(),
            tick: 0,
            play_from_tick: None,
            fraction_q16: 0,
            perspective: CapturePerspective::Radiant,
            viewport: VIEWPORT,
            camera: CameraTarget::KeepInitial,
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps,
            batching: CaptureBatching::Indirect,
        }
    }
}
