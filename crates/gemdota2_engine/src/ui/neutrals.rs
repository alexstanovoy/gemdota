//! What is told of neutral items: the Madstone gathered for the next of them, and themselves.
use crate::api::WorldFrame;
use alloc::{collections::BTreeMap, sync::Arc, vec::Vec};
use dotaoss_core::NEUTRAL_CRAFTING;
use dotaoss_proto::{Attribute, Cheat, HeroId, ItemId, NeutralEquipmentView, PlayerView, Team};
use gemdota2_ui::{ActionId, Image, Ratio, hud};

const _: () = assert!(hud::NEUTRAL_TIERS == NEUTRAL_CRAFTING.tiers.len());

/// What a player has gathered. A side is told of its own heroes, and a spectator of all.
pub(super) fn madstone(
    player: &PlayerView,
    viewer: Option<Team>,
    game_seconds: Option<u32>,
) -> Option<hud::Madstone> {
    let told = viewer.is_none_or(|viewer| player.team == viewer);
    let offer = player.neutral_offer.as_ref().filter(|_| told)?;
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

/// The tier that a neutral item was crafted at. The view tells only the levels that come of it.
pub(super) fn tier_of(held: &NeutralEquipmentView) -> Option<u8> {
    let first = dotaoss_core::neutral_artifact_tier(held.artifact)?;
    let Some(enchantment) = &held.enchantment else {
        return Some(first);
    };
    let level = Some(enchantment.level);
    let mut later = first..=NEUTRAL_CRAFTING.tiers.len() as u8;
    let crafted = later
        .find(|&tier| dotaoss_core::neutral_enchantment_level(tier, enchantment.item) == level);
    crafted.or(Some(first))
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
            let all = &tier.enchantments;
            let lists = [
                all.strength,
                all.agility,
                all.intelligence,
                all.universal,
                all.global,
            ];
            let mut enchantments: Vec<ItemId> = Vec::new();
            for enchantment in lists.into_iter().flatten() {
                if !enchantments.contains(&enchantment.item) {
                    enchantments.push(enchantment.item);
                }
            }
            let enchantments = enchantments.into_iter();
            artifacts.chain(enchantments.map(move |it| (on(hud::NeutralPart::Enchantment), it)))
        })
}

/// First artifact listed in `tier` (1-indexed), used when equipping an enchantment alone in Demo.
fn first_artifact(tier: u8) -> Option<ItemId> {
    let tier = NEUTRAL_CRAFTING
        .tiers
        .get(usize::from(tier).checked_sub(1)?)?;
    tier.artifact_pools
        .iter()
        .flat_map(|pool| pool.artifacts)
        .next()
        .map(|entry| entry.item)
}

/// Whether `item` is offered in `tier` for `hero` (`None` matches every hero, i.e. `ALL`).
pub(super) fn enchantment_for_hero(tier: u8, item: ItemId, hero: Option<HeroId>) -> bool {
    let Some(hero) = hero else {
        return true;
    };
    let Some(tier) = NEUTRAL_CRAFTING
        .tiers
        .get(usize::from(tier).saturating_sub(1))
    else {
        return false;
    };
    let all = &tier.enchantments;
    if all.global.iter().any(|entry| entry.item == item) {
        return true;
    }
    let Some(def) = dotaoss_core::hero_def(hero) else {
        return true;
    };
    let specific = match def.unit.primary {
        Some(Attribute::Strength) => all.strength,
        Some(Attribute::Agility) => all.agility,
        Some(Attribute::Intelligence) => all.intelligence,
        None => all.universal,
    };
    specific.iter().any(|entry| entry.item == item)
}

/// How to have a hero hold an item of the shop, beside the half of a neutral item that it has.
/// Preserves higher-tier enchantments when swapping to a lower-tier artifact, and pairs a default
/// artifact when an enchantment is picked first or cannot legally combine with a higher-tier one.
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
            if let Some(held) = held {
                let art_tier = dotaoss_core::neutral_artifact_tier(held.artifact)?;
                if art_tier <= shelf.tier && has_at(shelf.tier, item) {
                    (shelf.tier, held.artifact, Some(item))
                } else if let Some(tier) = (art_tier..=max_tier).find(|&t| has_at(t, item)) {
                    (tier, held.artifact, Some(item))
                } else if has_at(shelf.tier, item) {
                    (shelf.tier, first_artifact(shelf.tier)?, Some(item))
                } else {
                    return None;
                }
            } else if has_at(shelf.tier, item) {
                (shelf.tier, first_artifact(shelf.tier)?, Some(item))
            } else {
                return None;
            }
        }
        _ => {
            let old_tier = held.and_then(tier_of).unwrap_or(0);
            let old_ench = held.and_then(|h| h.enchantment.as_ref()).map(|e| e.item);
            if old_tier >= shelf.tier && old_ench.is_some_and(|e| has_at(old_tier, e)) {
                (old_tier, item, old_ench)
            } else {
                let fitting = old_ench.filter(|&e| has_at(shelf.tier, e));
                (shelf.tier, item, fitting)
            }
        }
    };
    Some(Cheat::EquipNeutral {
        tier,
        artifact,
        enchantment,
        curio_boost: false,
    })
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

/// How the heroes of a side come along with their neutral items, along with their hero id and
/// current neutral equipment for `View All` filtering and selection highlighting.
pub(super) fn crafters<'a>(
    frame: &'a WorldFrame<'a>,
    team: Team,
    faces: &'a BTreeMap<HeroId, Image>,
    items: &'a BTreeMap<ItemId, Image>,
    filter_base: u32,
    revision: u64,
) -> impl Iterator<Item = (hud::Crafter, HeroId, Option<NeutralEquipmentView>)> + 'a {
    let own = frame
        .players()
        .iter()
        .filter(move |player| player.team == team);
    own.filter_map(move |player| {
        let offer = player.neutral_offer.as_ref()?;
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
            .or_else(|| player.kit.as_ref().and_then(|kit| kit.neutral));
        let crafted = held.filter(|_| offer.crafted_tier > 0);
        Some((
            hud::Crafter {
                hero: faces.get(&player.hero).cloned(),
                progress,
                craftable: offer.offer_tier.filter(|_| !offer.artifacts.is_empty()),
                crafted: crafted
                    .map(|held| (offer.crafted_tier, items.get(&held.artifact).cloned())),
                filter_action: None,
            },
            player.hero,
            held,
        ))
    })
    .enumerate()
    .map(move |(index, (mut crafter, hero, held))| {
        crafter.filter_action = Some(ActionId::new(filter_base + index as u32, revision));
        (crafter, hero, held)
    })
}
