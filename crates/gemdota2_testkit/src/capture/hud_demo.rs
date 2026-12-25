//! The HUD of the hero demo with what a hand opens there: the pictures of build 7029 that show the
//! picker, the neutral items, what is told of a hero, and what Invoker chooses and looks up.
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
/// The button of the demo panel that gives a Scepter, which has no name.
const SCEPTER_BUTTON: [u32; 2] = [140, 364];
/// Where a drag over the world begins and how far it has come.
const DRAG: [[u32; 2]; 2] = [[700, 300], [1000, 520]];
/// A drag around all that stands near the hero.
const WIDE_DRAG: [[u32; 2]; 2] = [[300, 150], [1500, 850]];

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
    /// The window in which Invoker chooses what his Scepter does, with one option selected.
    UpgradeChoice,
    /// The card that tells the spells of Invoker.
    SpellCard,
    /// What is told of the innate ability of Kunkka.
    Innate,
    /// The box of a drag that selects units.
    SelectionBox,
    /// The bodies of Meepo down the left edge, and all of them in hand.
    Squad,
    /// What is told of an effect on the hero.
    Effect,
}

impl DemoStage {
    pub const ALL: [Self; 13] = [
        Self::Picker,
        Self::Neutrals,
        Self::EmptySlot,
        Self::Aghanim,
        Self::Madstone,
        Self::ItemTree,
        Self::ChargeRing,
        Self::UpgradeChoice,
        Self::SpellCard,
        Self::Innate,
        Self::SelectionBox,
        Self::Squad,
        Self::Effect,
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
            Self::UpgradeChoice => "demo_upgrade_choice",
            Self::SpellCard => "demo_spell_card",
            Self::Innate => "demo_innate",
            Self::SelectionBox => "demo_selection_box",
            Self::Squad => "demo_squad",
            Self::Effect => "demo_effect",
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
            Self::UpgradeChoice => (
                &[
                    &["inventory_slot_0", "AbilityButton"],
                    &["AghanimUpgradePicker", "Option1"],
                ],
                &["AghanimUpgradePicker", "Option1"],
            ),
            Self::SpellCard => (
                &[&["abilities", "Ability5", "InvokerSpellCardButton"]],
                &["InvokerSpellCard", "HideNames"],
            ),
            Self::Innate => (&[], &["@first:DOTAInnateDisplay", "InnateIcon"]),
            Self::SelectionBox => (&[], &["quickbuy", "ShopButton"]),
            Self::Squad => (
                &[
                    &["HudHeroDemoRoot", "LevelMaxSelectedHeroesButton"],
                    &["abilities", "Ability3", "LevelUpTab"],
                ],
                &["quickbuy", "ShopButton"],
            ),
            Self::Effect => (&[], &["buffs", "@first:DOTABuff"]),
        }
    }

    /// What must be on the screen for the picture to show anything, by its name.
    #[must_use]
    pub const fn shown(self) -> Option<&'static str> {
        match self {
            Self::UpgradeChoice => Some("AghanimUpgradePicker"),
            Self::SpellCard => Some("InvokerSpellCard"),
            Self::Innate => Some("DOTATooltipInnateWindow"),
            Self::Squad => Some("Unit1"),
            Self::Effect => Some("DOTATooltipBuffWindow"),
            _ => None,
        }
    }

    #[must_use]
    pub fn spec(self, pack: &Path) -> FrameSpec {
        let hero = match self {
            Self::EmptySlot | Self::UpgradeChoice | Self::SpellCard => HeroId::INVOKER,
            Self::Innate => HeroId::KUNKKA,
            Self::Squad => HeroId::MEEPO,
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
        let mut pointer_steps = Vec::new();
        if self == Self::UpgradeChoice {
            pointer_steps.extend([
                PointerStep::pixel_gesture(SCEPTER_BUTTON, PointerGesture::Down, 0),
                PointerStep::pixel_gesture(SCEPTER_BUTTON, PointerGesture::Up, SETTLED),
            ]);
        }
        pointer_steps.extend(clicks.iter().flat_map(press));
        if self == Self::ChargeRing {
            pointer_steps.extend([
                PointerStep::pixel_gesture(GROUND, PointerGesture::Down, 0),
                PointerStep::pixel_gesture(GROUND, PointerGesture::Up, 0),
            ]);
            pointer_steps.extend([(); 60].map(|()| PointerStep::move_pixel(GROUND, SETTLED)));
        }
        if self == Self::SelectionBox {
            let [from, to] = DRAG;
            pointer_steps.extend([
                PointerStep::pixel_gesture(from, PointerGesture::Down, 0),
                PointerStep::move_pixel(to, SETTLED),
            ]);
        } else if self == Self::Squad {
            let [from, to] = WIDE_DRAG;
            pointer_steps.extend([
                PointerStep::pixel_gesture(from, PointerGesture::Down, 0),
                PointerStep::move_pixel(to, SETTLED),
                PointerStep::pixel_gesture(to, PointerGesture::Up, SETTLED),
            ]);
        } else {
            pointer_steps.push(PointerStep::hover_panel(rest, SETTLED));
        }
        if self == Self::Effect {
            // The row of effects goes up as the tabs over the abilities come.
            pointer_steps.push(PointerStep::hover_panel(rest, SETTLED));
        }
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
