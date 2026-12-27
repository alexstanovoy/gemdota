//! What is told of neutral items: the Madstone gathered for the next of them, and themselves.
use crate::api::WorldFrame;
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use dotaoss_core::NEUTRAL_CRAFTING;
use dotaoss_proto::{
    Attribute, Cheat, HeroId, ItemId, NeutralEquipmentView, PlayerView, SlotId, Team,
};
use gemdota2_ui::{ActionId, Image, Ratio, hud};

const _: () = assert!(hud::NEUTRAL_TIERS == NEUTRAL_CRAFTING.tiers.len());

/// What a player has gathered. A side is told of its own heroes, and a spectator of all.
pub(super) fn madstone(
    player: &PlayerView,
    viewer: Option<Team>,
    game_seconds: Option<u32>,
) -> Option<hud::Madstone> {
    let told = viewer.is_none_or(|viewer| player.team == viewer);
    let offer = player.neutral_offer().filter(|_| told)?;
    let tier = offer.offer_tier?;
    let at_limit = offer.madstone_cap.is_some_and(|cap| offer.madstone >= cap);
    let next = NEUTRAL_CRAFTING.tiers.get(usize::from(tier) - 1)?;
    let left = next.start_seconds.saturating_sub(game_seconds.unwrap_or(0));
    Some(hud::Madstone {
        count: offer.madstone,
        cost: offer.craft_cost?,
        tier,
        craftable: !offer.artifacts.is_empty(),
        opens_in: at_limit.then_some(left),
    })
}

/// How long the match has gone on, once it has begun.
pub(super) fn game_seconds(frame: &WorldFrame<'_>) -> Option<u32> {
    u32::try_from(frame.game_time().micros().div_euclid(1_000_000)).ok()
}

/// When the tiers open. The latest that is open at a time of the match is the active one.
pub(super) fn tier_times(game_seconds: Option<u32>) -> [hud::TierTime; hud::NEUTRAL_TIERS] {
    let latest = usize::from(dotaoss_core::unlocked_neutral_tiers(game_seconds));
    core::array::from_fn(|index| hud::TierTime {
        opens: NEUTRAL_CRAFTING.tiers[index].start_seconds,
        active: index + 1 == latest,
    })
}

/// The tier that a neutral item was crafted at.
pub(super) fn tier_of(held: &NeutralEquipmentView) -> Option<u8> {
    if let Some(tier) = held.crafted_tier() {
        return Some(tier);
    }
    let first = held.artifact.and_then(dotaoss_core::neutral_artifact_tier);
    let Some(enchantment) = &held.enchantment else {
        return first;
    };
    let level = Some(enchantment.level);
    let start = first.unwrap_or(1);
    let mut later = start..=NEUTRAL_CRAFTING.tiers.len() as u8;
    let crafted = later
        .find(|&tier| dotaoss_core::neutral_enchantment_level(tier, enchantment.item) == level);
    crafted.or(first)
}

/// What the tiers have, in the order that the shop lists it. A hero can have an enchantment that
/// goes with its attribute, so that several attributes may tell of the same one.
pub(super) fn shelves() -> impl Iterator<Item = (hud::NeutralShelf, ItemId)> {
    NEUTRAL_CRAFTING
        .tiers
        .iter()
        .zip(1..)
        .flat_map(|(tier, number)| {
            let on = move |part| hud::NeutralShelf { part, tier: number };
            let artifacts = tier.artifact_pools.iter().flat_map(|pool| pool.artifacts);
            let artifacts = artifacts.map(move |it| (on(hud::NeutralPart::Artifact), it.item));
            let enchantments = enchantments_for_hero(number, None).into_iter();
            artifacts.chain(enchantments.map(move |it| (on(hud::NeutralPart::Enchantment), it)))
        })
}

/// Ordered enchantments for `tier` (`1..=NEUTRAL_TIERS`).
/// - `None` (`ALL` view): attribute pools first, then global (stock View All shelf order).
/// - `Some(hero)` (hero filter): global enchantments first, then the hero's primary-attribute
///   enchantments (matching Dota 2 build 7029 hero-filtered View All order).
pub(super) fn enchantments_for_hero(tier: u8, hero: Option<HeroId>) -> Vec<ItemId> {
    let Some(tier) = NEUTRAL_CRAFTING
        .tiers
        .get(usize::from(tier).saturating_sub(1))
    else {
        return Vec::new();
    };
    let all = &tier.enchantments;
    let mut out: Vec<ItemId> = Vec::new();
    let mut push_slice = |entries: &[dotaoss_core::NeutralEnchantment]| {
        for entry in entries {
            if !out.contains(&entry.item) {
                out.push(entry.item);
            }
        }
    };
    let Some(hero) = hero else {
        for list in [
            all.strength,
            all.agility,
            all.intelligence,
            all.universal,
            all.global,
        ] {
            push_slice(list);
        }
        return out;
    };
    push_slice(all.global);
    if let Some(def) = dotaoss_core::hero_def(hero) {
        let specific = match def.unit.primary {
            Some(Attribute::Strength) => all.strength,
            Some(Attribute::Agility) => all.agility,
            Some(Attribute::Intelligence) => all.intelligence,
            None => all.universal,
        };
        push_slice(specific);
    } else {
        for list in [all.strength, all.agility, all.intelligence, all.universal] {
            push_slice(list);
        }
    }
    out
}

/// How to have a hero hold an item of the shop, beside the half of a neutral item that it has.
/// Preserves higher-tier enchantments when swapping to a lower-tier artifact, and never swaps or
/// invents an artifact the player did not click when `Cheat::EquipNeutral` cannot express the pair.
pub(super) fn equip(
    held: Option<&NeutralEquipmentView>,
    shelf: hud::NeutralShelf,
    item: ItemId,
) -> Option<Cheat> {
    let max_tier = NEUTRAL_CRAFTING.tiers.len() as u8;
    let has_at =
        |tier: u8, ench: ItemId| dotaoss_core::neutral_enchantment_level(tier, ench).is_some();
    let (tier, artifact, enchantment) = match shelf.part {
        hud::NeutralPart::Enchantment => {
            let old_art = held.and_then(|h| h.artifact);
            let tier = if has_at(shelf.tier, item) {
                shelf.tier
            } else {
                (1..=max_tier).find(|&t| has_at(t, item))?
            };
            let level = dotaoss_core::neutral_enchantment_level(tier, item)?;
            let art_tier = old_art
                .and_then(dotaoss_core::neutral_artifact_tier)
                .unwrap_or(0);
            (
                tier.max(art_tier),
                old_art,
                Some(dotaoss_proto::NeutralEnchantmentView { item, level }),
            )
        }
        _ => {
            let old_tier = held.and_then(tier_of).unwrap_or(0);
            let old_ench = held.and_then(|h| h.enchantment);
            if old_tier >= shelf.tier && old_ench.is_some_and(|e| has_at(old_tier, e.item)) {
                (old_tier, Some(item), old_ench)
            } else {
                let fitting = old_ench.and_then(|e| {
                    dotaoss_core::neutral_enchantment_level(shelf.tier, e.item).map(|level| {
                        dotaoss_proto::NeutralEnchantmentView {
                            item: e.item,
                            level,
                        }
                    })
                });
                (shelf.tier, Some(item), fitting)
            }
        }
    };
    Some(Cheat::EquipNeutral {
        tier: dotaoss_proto::CheatNeutralTier::new(tier),
        artifact,
        enchantment,
        curio_boost: false,
    })
}

/// Per-crafter identity and neutral state used by the `View All` hero filter.
#[derive(Clone, Debug)]
pub(super) struct CrafterMeta {
    pub slot: SlotId,
    pub hero: HeroId,
    pub crafted_tier: u8,
    pub offer_tier: Option<u8>,
    pub offered_artifacts: Vec<ItemId>,
    pub offered_enchantments: Vec<ItemId>,
    pub held: Option<NeutralEquipmentView>,
}

/// Leaves of the values of an item those of one level, without the ones it does not give yet.
pub(super) fn at_level(item: &mut hud::Details, level: u8) {
    let index = usize::from(level.max(1)) - 1;
    for special in &mut item.specials {
        let last = special.levels.len().saturating_sub(1);
        special.levels = special
            .levels
            .drain(..)
            .skip(index.min(last))
            .take(1)
            .collect();
    }
    let gives = |value: &Arc<str>| value.trim_end_matches('%') != "0";
    item.specials
        .retain(|special| special.levels.iter().any(gives));
}

/// How the heroes of a side come along with their neutral items, along with their seat identity,
/// disclosed offer pool, and crafted equipment for `View All` hero filtering.
pub(super) fn crafters<'a>(
    frame: &'a WorldFrame<'a>,
    team: Team,
    faces: &'a BTreeMap<HeroId, Image>,
    items: &'a BTreeMap<ItemId, Image>,
    filter_base: u32,
    revision: u64,
) -> impl Iterator<Item = (hud::Crafter, CrafterMeta)> + 'a {
    let own = frame
        .players()
        .iter()
        .filter(move |player| player.team == team);
    own.filter_map(move |player| {
        let offer = player.neutral_offer()?;
        let gathered = offer
            .craft_cost
            .and_then(|cost| Ratio::fraction(u32::from(offer.madstone), u32::from(cost)));
        let progress = core::array::from_fn(|index| {
            let tier = index as u8 + 1;
            if tier <= offer.crafted_tier {
                Ratio::ONE
            } else if offer.offer_tier == Some(tier) {
                gathered.unwrap_or(Ratio::ZERO)
            } else {
                Ratio::ZERO
            }
        });
        let held = player
            .unit
            .and_then(|id| frame.unit(id))
            .and_then(|unit| unit.observation().neutral)
            .or_else(|| player.kit().and_then(|kit| kit.neutral));
        let crafted = held.filter(|_| offer.crafted_tier > 0);
        let meta = CrafterMeta {
            slot: player.slot,
            hero: player.hero,
            crafted_tier: offer.crafted_tier,
            offer_tier: offer.offer_tier,
            offered_artifacts: offer.artifacts.clone(),
            offered_enchantments: offer.enchantments.iter().map(|e| e.item).collect(),
            held,
        };
        Some((
            hud::Crafter {
                hero: faces.get(&player.hero).cloned(),
                progress,
                craftable: offer.offer_tier.filter(|_| !offer.artifacts.is_empty()),
                crafted: crafted.map(|held| {
                    (
                        offer.crafted_tier,
                        held.artifact.and_then(|id| items.get(&id).cloned()),
                    )
                }),
                filter_action: None,
            },
            meta,
        ))
    })
    .enumerate()
    .map(move |(index, (mut crafter, meta))| {
        crafter.filter_action = Some(ActionId::new(filter_base + index as u32, revision));
        (crafter, meta)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn hero_filtered_enchantments_order_global_first_then_own_attribute_while_all_preserves_shelf_order()
     {
        let positions_in_all = |tier: u8, hero: HeroId| -> Vec<usize> {
            let all = enchantments_for_hero(tier, None);
            enchantments_for_hero(tier, Some(hero))
                .into_iter()
                .map(|id| all.iter().position(|&item| item == id).unwrap())
                .collect()
        };

        // Universal hero (Abaddon): verified against Dota 2 build 7029 View All hero filter.
        assert_eq!(positions_in_all(1, HeroId::ABADDON), vec![4, 5, 2, 3]);
        assert_eq!(positions_in_all(2, HeroId::ABADDON), vec![8, 9, 3, 5, 7]);
        assert_eq!(positions_in_all(3, HeroId::ABADDON), vec![8, 9, 3, 5, 7]);
        assert_eq!(positions_in_all(4, HeroId::ABADDON), vec![4, 5, 6, 7, 3]);

        // Strength hero (Axe): global enchantments first, then Strength enchantments.
        assert_eq!(positions_in_all(1, HeroId::AXE), vec![4, 5, 0, 1]);
        assert_eq!(positions_in_all(2, HeroId::AXE), vec![8, 9, 0, 1, 2]);
        assert_eq!(positions_in_all(3, HeroId::AXE), vec![8, 9, 0, 1, 2]);
        assert_eq!(positions_in_all(4, HeroId::AXE), vec![4, 5, 6, 7, 0]);

        // Agility hero (Sniper): global enchantments first, then Agility enchantments.
        assert_eq!(positions_in_all(1, HeroId::SNIPER), vec![4, 5, 2, 0]);
        assert_eq!(positions_in_all(2, HeroId::SNIPER), vec![8, 9, 3, 0, 4]);
        assert_eq!(positions_in_all(3, HeroId::SNIPER), vec![8, 9, 3, 0, 4]);
        assert_eq!(positions_in_all(4, HeroId::SNIPER), vec![4, 5, 6, 7, 1]);

        // Intelligence hero (Lina): global enchantments first, then Intelligence enchantments.
        assert_eq!(positions_in_all(1, HeroId::LINA), vec![4, 5, 3, 1]);
        assert_eq!(positions_in_all(2, HeroId::LINA), vec![8, 9, 5, 1, 6]);
        assert_eq!(positions_in_all(3, HeroId::LINA), vec![8, 9, 5, 1, 6]);
        assert_eq!(positions_in_all(4, HeroId::LINA), vec![4, 5, 6, 7, 2]);

        // Verify ALL shelf order preserves [strength, agility, intelligence, universal, global]
        // deduplicated, and every primary attribute matches [global, own] exactly across all tiers.
        for tier in 1..=NEUTRAL_CRAFTING.tiers.len() as u8 {
            let e = &NEUTRAL_CRAFTING.tiers[usize::from(tier - 1)].enchantments;
            let mut expected_all = Vec::new();
            for slice in [e.strength, e.agility, e.intelligence, e.universal, e.global] {
                for entry in slice {
                    if !expected_all.contains(&entry.item) {
                        expected_all.push(entry.item);
                    }
                }
            }
            assert_eq!(enchantments_for_hero(tier, None), expected_all);
            for (hero, own) in [
                (HeroId::AXE, e.strength),
                (HeroId::SNIPER, e.agility),
                (HeroId::LINA, e.intelligence),
                (HeroId::ABADDON, e.universal),
            ] {
                let mut expected = Vec::new();
                for slice in [e.global, own] {
                    for entry in slice {
                        if !expected.contains(&entry.item) {
                            expected.push(entry.item);
                        }
                    }
                }
                assert_eq!(enchantments_for_hero(tier, Some(hero)), expected);
            }
        }
    }
}
