//! The window in which a hero chooses what its Scepter or its Shard does.
use super::{HudPress, MatchHud, aghs, tooltip};
use crate::api::{Action, Input, WorldFrame};
use crate::upgrade::{UPGRADES, is_carried, waits_for_choice};
use alloc::vec::Vec;
use dotaoss_proto::{PlayerView, UnitView, UpgradeKind};
use gemdota2_assets::Aghanim;
use gemdota2_ui::{ActionId, hud};

const OPTION_BASE: u32 = (1 << 18) + 384;
const CONFIRM_KEY: u32 = OPTION_BASE + 16;
const CLOSE_KEY: u32 = OPTION_BASE + 17;
const BADGE_KEY: u32 = OPTION_BASE + 18;
// Every option has a key of its own, by its number from one.
const _: () = assert!(hud::MAX_OPTIONS < (CONFIRM_KEY - OPTION_BASE) as usize);

/// Which upgrade the open window is for, and the number of what is selected in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Open {
    upgrade: UpgradeKind,
    selected: Option<u8>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct UpgradeChoice {
    open: Option<Open>,
    /// What the badge opens the window for.
    badge: Option<UpgradeKind>,
    revision: u64,
}

impl UpgradeChoice {
    fn open(&mut self, upgrade: UpgradeKind) {
        // The key of an item whose window is open does nothing to it.
        if self.open.is_none_or(|open| open.upgrade != upgrade) {
            self.set(Some(Open {
                upgrade,
                selected: None,
            }));
        }
    }

    fn set(&mut self, open: Option<Open>) {
        self.open = open;
        self.revision = self.revision.wrapping_add(1);
    }

    fn action(&self, key: u32) -> ActionId {
        ActionId::new(key, self.revision)
    }
}

impl MatchHud {
    /// Let the player choose what this upgrade does. The window closes by itself once that is done.
    pub fn choose_upgrade(&mut self, upgrade: UpgradeKind) {
        self.upgrade_choice.open(upgrade);
    }

    pub(super) fn close_upgrade_choice(&mut self) -> bool {
        let was_open = self.upgrade_choice.open.is_some();
        if was_open {
            self.upgrade_choice.set(None);
        }
        was_open
    }

    /// The window as it is now, for a hero that its player commands.
    pub(super) fn build_upgrade_picker(
        &mut self,
        frame: &WorldFrame<'_>,
        hero: Option<(&PlayerView, &UnitView)>,
    ) -> Option<hud::UpgradePicker> {
        let waits =
            |upgrade| hero.is_some_and(|(player, unit)| waits_for_choice(player, unit, upgrade));
        // Where an item stands for the upgrade, it is that which is used.
        let has_no_item = |upgrade| hero.is_some_and(|(_, unit)| !is_carried(unit, upgrade));
        let mut upgrades = UPGRADES.into_iter();
        self.upgrade_choice.badge = upgrades.find(|&one| waits(one) && has_no_item(one));
        let open = self.upgrade_choice.open?;
        let Some((player, unit)) = hero.filter(|_| waits(open.upgrade)) else {
            self.close_upgrade_choice();
            return None;
        };
        let owner = tooltip::HeroBonusContext::from_views(frame, Some(player), Some(unit));
        let (item, aghanim) = match open.upgrade {
            UpgradeKind::Scepter => (hud::UpgradeItem::Scepter, Aghanim::Scepter),
            UpgradeKind::Shard => (hud::UpgradeItem::Shard, Aghanim::Shard),
        };
        let choice = &self.upgrade_choice;
        let told = aghs::Upgrades {
            ui: &self.hud.ui,
            scripts: &self.scripts,
            icons: &self.ability_icons,
            rate: frame.rate(),
        };
        let options = told.options(unit, &owner, aghanim);
        let options = options
            .into_iter()
            .map(|(option, upgrades)| hud::PickerOption {
                upgrades,
                selected: open.selected == Some(option),
                action: choice.action(OPTION_BASE + u32::from(option)),
            });
        Some(hud::UpgradePicker {
            item,
            options: options.collect::<Vec<_>>(),
            confirm: open.selected.map(|_| choice.action(CONFIRM_KEY)),
            close: choice.action(CLOSE_KEY),
        })
    }

    pub(super) fn badge_action(&self) -> Option<ActionId> {
        let choice = &self.upgrade_choice;
        choice.badge.map(|_| choice.action(BADGE_KEY))
    }

    /// What a press in the window does. None if it is not in there.
    pub(super) fn press_upgrade_choice(&mut self, action: ActionId) -> Option<Option<HudPress>> {
        let key = action.key();
        if !(OPTION_BASE..=BADGE_KEY).contains(&key) {
            return None;
        }
        if action.revision() != self.upgrade_choice.revision {
            return Some(None);
        }
        let open = self.upgrade_choice.open;
        match (key, open) {
            (BADGE_KEY, _) => {
                let upgrade = self.upgrade_choice.badge?;
                self.choose_upgrade(upgrade);
            }
            (CONFIRM_KEY, Some(open)) => {
                let shown = self.shown.filter(|shown| shown.command_seat.is_some());
                let order = shown.zip(open.selected).map(|(shown, option)| {
                    let action = Action::ChooseUpgrade(open.upgrade, option);
                    HudPress::Command(Input::Play(shown.stamp, action))
                });
                self.close_upgrade_choice();
                return Some(order);
            }
            (CLOSE_KEY, _) => {
                self.close_upgrade_choice();
            }
            (_, Some(open)) => {
                let selected = u8::try_from(key - OPTION_BASE).ok();
                self.upgrade_choice.set(Some(Open { selected, ..open }));
            }
            (_, None) => return Some(None),
        }
        Some(Some(HudPress::HudStateChanged))
    }
}
