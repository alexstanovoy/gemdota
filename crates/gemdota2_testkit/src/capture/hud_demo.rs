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
}

impl DemoStage {
    pub const ALL: [Self; 5] = [
        Self::Picker,
        Self::Neutrals,
        Self::EmptySlot,
        Self::Aghanim,
        Self::Madstone,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Picker => "demo_picker",
            Self::Neutrals => "demo_neutrals",
            Self::EmptySlot => "demo_empty_slot",
            Self::Aghanim => "demo_aghanim",
            Self::Madstone => "demo_madstone",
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
        }
    }

    #[must_use]
    pub fn spec(self, pack: &Path) -> FrameSpec {
        let hero = match self {
            Self::EmptySlot => HeroId::INVOKER,
            Self::Aghanim => HeroId::HUSKAR,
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
