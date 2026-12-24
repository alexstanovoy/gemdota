//! The icons of items that look different in some state. The script of an item names one icon alone,
//! and the client of build 7029 picks the others itself: these are the ones whose names it holds, by
//! the state in which it was filmed to show them. Pictures without a name in it, as `buckler_active`,
//! are never shown.
use gemdota2_assets::ItemFace::{self, *};

pub(crate) const ITEM_FACES: &[(&str, ItemFace, &str)] = &[
    ("item_radiance", SwitchedOff, "radiance_inactive"),
    ("item_armlet", SwitchedOn, "armlet_active"),
    (
        "item_berserkers_sabatons",
        SwitchedOn,
        "berserkers_sabatons_active",
    ),
    ("item_rapier", SwitchedOn, "rapier_alt"),
    (
        "item_stonefeather_satchel",
        SwitchedOn,
        "stonefeather_satchel_feathers",
    ),
    (
        "item_stonefeather_satchel",
        SwitchedOff,
        "stonefeather_satchel_rocks",
    ),
    ("item_power_treads", Strength, "power_treads_str"),
    ("item_power_treads", Agility, "power_treads_agi"),
    ("item_power_treads", Intelligence, "power_treads_int"),
    ("item_ward_dispenser", Sentries, "ward_dispenser_sentry"),
    ("item_tranquil_boots", Ready, "tranquil_boots_active"),
    ("item_bottle", Empty, "bottle_empty"),
    ("item_bottle", OneCharge, "bottle_small"),
    ("item_bottle", TwoCharges, "bottle_medium"),
    ("item_bottle", WaterRune, "bottle_water"),
    ("item_bottle", BountyRune, "bottle_bounty"),
    ("item_bottle", HasteRune, "bottle_haste"),
    ("item_bottle", DamageRune, "bottle_doubledamage"),
    ("item_bottle", ArcaneRune, "bottle_arcane"),
    ("item_bottle", RegenerationRune, "bottle_regeneration"),
    ("item_bottle", IllusionRune, "bottle_illusion"),
    ("item_bottle", InvisibilityRune, "bottle_invisibility"),
    ("item_bottle", ShieldRune, "bottle_shield"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_face_is_of_an_item_of_the_rules_and_has_a_state_of_its_own() {
        let mut states = BTreeSet::new();
        for &(item, face, _) in ITEM_FACES {
            assert!(dotaoss_core::item_by_key(item).is_some(), "{item}");
            assert!(states.insert((item, face)), "{item} has two of {face:?}");
        }
    }
}
