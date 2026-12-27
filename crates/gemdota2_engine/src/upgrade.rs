//! The upgrades of Aghanim that do nothing until their hero chooses what they do.
use dotaoss_core::admission::{carries_scepter, carries_shard};
use dotaoss_core::{SCEPTER_ITEM, SHARD_ITEM, numbered_upgrade_options_among};
use dotaoss_proto::{ItemId, PlayerView, UnitView, UpgradeKind};

pub(crate) const UPGRADES: [UpgradeKind; 2] = [UpgradeKind::Scepter, UpgradeKind::Shard];

/// The upgrade that an item brings.
pub(crate) fn upgrade_of(item: ItemId) -> Option<UpgradeKind> {
    match item {
        SCEPTER_ITEM => Some(UpgradeKind::Scepter),
        SHARD_ITEM => Some(UpgradeKind::Shard),
        _ => None,
    }
}

/// Whether an item in the inventory of `hero` stands for the upgrade.
pub(crate) fn is_carried(hero: &UnitView, upgrade: UpgradeKind) -> bool {
    match upgrade {
        UpgradeKind::Scepter => carries_scepter(hero),
        UpgradeKind::Shard => carries_shard(hero),
    }
}

/// Whether the hero of `player` is one that chooses what its upgrades do.
pub(crate) fn chooses(player: &PlayerView, hero: &UnitView) -> bool {
    let abilities = hero.abilities.iter().map(|ability| ability.id);
    player.unit == Some(hero.id) && numbered_upgrade_options_among(abilities) > 0
}

/// Whether the hero of `player` has this upgrade, consumed or as an item.
pub(crate) fn is_held(player: &PlayerView, hero: &UnitView, upgrade: UpgradeKind) -> bool {
    let is_consumed = player.upgrades().is_some_and(|held| match upgrade {
        UpgradeKind::Scepter => held.scepter_blessing,
        UpgradeKind::Shard => held.shard,
    });
    is_consumed || is_carried(hero, upgrade)
}

/// Whether the hero of `player` has this upgrade, and nothing of it until it has chosen.
pub(crate) fn waits_for_choice(player: &PlayerView, hero: &UnitView, upgrade: UpgradeKind) -> bool {
    let is_open = player.upgrades().is_some_and(|held| match upgrade {
        UpgradeKind::Scepter => held.scepter_option == 0,
        UpgradeKind::Shard => held.shard_option == 0,
    });
    is_open && chooses(player, hero) && is_held(player, hero, upgrade)
}
