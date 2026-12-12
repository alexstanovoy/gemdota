//! Expectations transcribed directly from the 7.42a build 6997 KV, ASEQ and ANIM tables.
mod support;

use gemdota2_anim::*;
use support::{Install, hero};

#[test]
fn script_preserves_three_gesture_slots_absence_levels_and_channels() {
    let install = Install::open();
    let abilities = install.script("scripts/npc/npc_abilities.txt");
    let global = abilities.get("DOTAAbilities").unwrap();
    let rows = [
        (
            "axe",
            "axe_berserkers_call",
            "ACT_DOTA_OVERRIDE_ABILITY_1",
            Some(GestureSlot::Default),
            300_000,
        ),
        (
            "abaddon",
            "abaddon_borrowed_time",
            "ACT_DOTA_CAST_ABILITY_4",
            Some(GestureSlot::Absolute),
            0,
        ),
        (
            "kez",
            "kez_switch_weapons",
            "ACT_DOTA_CAST_ABILITY_5",
            Some(GestureSlot::Attack),
            0,
        ),
        (
            "pudge",
            "pudge_meat_hook",
            "ACT_DOTA_CAST_ABILITY_1",
            None,
            300_000,
        ),
        (
            "faceless_void",
            "faceless_void_chronosphere",
            "ACT_DOTA_CAST_ABILITY_4",
            None,
            350_000,
        ),
        (
            "phoenix",
            "phoenix_supernova",
            "ACT_DOTA_CAST_ABILITY_5",
            None,
            10_000,
        ),
        (
            "legion_commander",
            "legion_commander_duel",
            "ACT_DOTA_CAST_ABILITY_4",
            None,
            300_000,
        ),
    ];
    for (name, key, activity, slot, point) in rows {
        let file = install.hero(name);
        let unit = hero(&file, name);
        let animation = AbilityAnimation::read(global, unit, key).unwrap().unwrap();
        assert_eq!(animation.cast, Some(activity));
        assert_eq!(animation.gesture, slot);
        assert_eq!(animation.cast_point(1), Some(Span(point)));
        assert_eq!(animation.channel, None);
    }
    let file = install.hero("pudge");
    let unit = hero(&file, "pudge");
    let binding = AbilityAnimation::read(global, unit, "pudge_dismember")
        .unwrap()
        .unwrap();
    assert_eq!(binding.channel, Some("ACT_DOTA_CHANNEL_ABILITY_4"));
    assert_eq!(binding.cast_point(3), Some(Span(300_000)));
    assert_eq!(binding.cast_point(0), None);
    assert_eq!(binding.cast_point(4), None);
    assert_eq!(attack_point(unit, None).unwrap(), Some(Span(500_000)));
    assert_eq!(
        AbilityAnimation::read(global, unit, "missing").unwrap(),
        None
    );
}
