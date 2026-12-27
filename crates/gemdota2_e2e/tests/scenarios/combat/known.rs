//! What fights change on the pictures of build 7029, and where ours are known to be further from
//! them than usual.
use super::super::change::{Areas, Change, Known, Part, table, within};

/// Where the fights are. Towers shoot, lamps burn and leaves fall elsewhere. The cloud of Razor hangs
/// high over it.
pub(super) const AREAS: &Areas = &[
    (
        "razor_eye_of_the_storm/",
        Part::Only([[480.0, 120.0], [1480.0, 760.0]]),
    ),
    // No match tells whom a wave heals after the first, so it is looked at up to there. The game goes on
    // to three more.
    (
        "dazzle_shadow_wave/",
        Part::Only([[480.0, 360.0], [1016.0, 760.0]]),
    ),
    // Nor does one tell of beetles in flight, of which the game shows some all around. Here is the victim
    // with what hangs on it.
    (
        "weaver_the_swarm/",
        Part::Only([[960.0, 480.0], [1120.0, 640.0]]),
    ),
    ("", Part::Only([[480.0, 360.0], [1480.0, 760.0]])),
];

/// By the names of the pictures.
pub(super) fn of_the_game() -> Vec<(&'static str, Change)> {
    table(include_str!("change.tsv"))
}

/// By how much at most, and why.
pub(super) const KNOWN: &Known = &[
    (
        "the hero of the game is larger, before the order as well",
        &[
            ("pudge_flesh_heap/01_0200ms", within(2.4, 60.0, 24.0)),
            ("pudge_flesh_heap/02_0600ms", within(2.2, 60.0, 24.0)),
            ("pudge_flesh_heap/03_1200ms", within(2.2, 60.0, 24.0)),
            ("pudge_flesh_heap/04_2500ms", within(2.2, 60.0, 24.0)),
            ("pudge_flesh_heap/05_4500ms", within(2.2, 60.0, 24.0)),
        ],
    ),
    (
        "a bolt leaps on a few hundredths of a second earlier or later and flickers by chance, and a \
         tower shoots at another moment",
        &[
            ("zuus_arc_lightning/04_1000ms", within(3.3, 155.0, 44.0)),
            ("zuus_arc_lightning/05_1200ms", within(1.8, 60.0, 24.0)),
            ("rubick_fade_bolt/02_0550ms", within(1.7, 115.0, 24.0)),
            ("rubick_fade_bolt/03_0800ms", within(1.7, 115.0, 24.0)),
            ("rubick_fade_bolt/04_1000ms", within(1.85, 170.0, 24.0)),
            (
                "harpy_storm_chain_lightning/01_0250ms",
                within(2.4, 150.0, 24.0),
            ),
            (
                "harpy_storm_chain_lightning/02_0550ms",
                within(2.0, 150.0, 24.0),
            ),
            (
                "harpy_storm_chain_lightning/03_0800ms",
                within(1.7, 130.0, 26.0),
            ),
            (
                "harpy_storm_chain_lightning/04_1000ms",
                within(2.1, 245.0, 24.0),
            ),
            (
                "harpy_storm_chain_lightning/05_1200ms",
                within(2.0, 60.0, 28.0),
            ),
            ("item_mjollnir_chain/01_0100ms", within(1.7, 60.0, 40.0)),
            ("item_mjollnir_chain/02_0300ms", within(1.9, 60.0, 26.0)),
            ("item_mjollnir_chain/03_0400ms", within(1.7, 120.0, 24.0)),
            ("item_maelstrom_chain/02_0300ms", within(2.0, 185.0, 24.0)),
            ("item_maelstrom_chain/03_0400ms", within(2.7, 210.0, 24.0)),
            ("item_maelstrom_chain/06_1100ms", within(1.9, 210.0, 28.0)),
        ],
    ),
    (
        "the same, and in the game whoever kills a hero shines with a new level",
        &[
            (
                "zuus_arc_lightning_kill/01_0250ms",
                within(1.7, 295.0, 43.0),
            ),
            (
                "zuus_arc_lightning_kill/03_0800ms",
                within(1.7, 205.0, 24.0),
            ),
            (
                "zuus_arc_lightning_kill/04_1000ms",
                within(1.7, 200.0, 24.0),
            ),
            (
                "item_mjollnir_chain_kill/01_0100ms",
                within(1.7, 95.0, 24.0),
            ),
            (
                "item_mjollnir_chain_kill/02_0300ms",
                within(2.4, 65.0, 24.0),
            ),
            (
                "item_mjollnir_chain_kill/04_0600ms",
                within(1.7, 125.0, 24.0),
            ),
            (
                "item_mjollnir_chain_kill/05_0800ms",
                within(1.7, 145.0, 28.0),
            ),
            (
                "item_mjollnir_chain_kill/06_1100ms",
                within(1.9, 60.0, 26.0),
            ),
        ],
    ),
    (
        "it is laid in that very moment, and here it is a frame old",
        &[(
            "templar_assassin_psionic_trap/01_0400ms",
            within(5.1, 225.0, 69.0),
        )],
    ),
    (
        "whoever walks into a trap sets out a moment earlier than in the game",
        &[
            (
                "arc_warden_spark_wraith_caught/02_0900ms",
                within(1.9, 60.0, 24.0),
            ),
            (
                "arc_warden_spark_wraith_caught/04_1500ms",
                within(1.9, 65.0, 24.0),
            ),
            (
                "arc_warden_spark_wraith_caught/06_2500ms",
                within(1.7, 185.0, 24.0),
            ),
            (
                "techies_land_mines_blast/01_0800ms",
                within(1.7, 95.0, 24.0),
            ),
        ],
    ),
    (
        "the missile left a few hundredths of a second earlier than in the game",
        &[
            ("item_desolator/04_0750ms", within(1.7, 110.0, 24.0)),
            ("item_desolator/05_0900ms", within(1.7, 185.0, 31.0)),
            ("enchantress_impetus/05_0900ms", within(1.7, 130.0, 24.0)),
            ("viper_poison_attack/04_0700ms", within(1.7, 90.0, 24.0)),
        ],
    ),
    (
        "the autocast attack walks in to base attack range before the missile leaves, so it lands \
         about a seventh of a second later than in the game",
        &[
            ("jakiro_liquid_fire/02_0650ms", within(1.7, 75.0, 24.0)),
            ("jakiro_liquid_fire/03_0800ms", within(4.5, 180.0, 70.0)),
        ],
    ),
    (
        "the missile left a fifth of a second later than in the game",
        &[
            ("item_skadi/02_0450ms", within(1.7, 96.0, 24.0)),
            ("item_skadi/03_0600ms", within(1.8, 90.0, 24.0)),
            ("item_skadi/04_0750ms", within(1.7, 70.0, 24.0)),
        ],
    ),
    (
        "how grey each puff of a cloud is, and where individual sparks or drops fall, is by chance",
        &[
            ("razor_eye_of_the_storm/04_3000ms", within(1.7, 65.0, 25.0)),
            ("sniper_shrapnel_rain/02_1800ms", within(1.7, 105.0, 24.0)),
            ("weaver_the_swarm/02_0800ms", within(1.7, 60.0, 24.0)),
        ],
    ),
    (
        "the channel lights the ground green in the game at that moment",
        &[("pugna_life_drain/03_1500ms", within(1.9, 70.0, 26.0))],
    ),
    (
        "hardly anything is there but the caster, who stands otherwise than in the game",
        &[
            ("pudge_meat_hook_missed/06_2000ms", within(4.8, 60.0, 24.0)),
            ("techies_land_mines/02_1000ms", within(2.2, 130.0, 36.0)),
            ("techies_land_mines/03_1800ms", within(1.7, 75.0, 24.0)),
            ("techies_land_mines/06_8000ms", within(1.7, 65.0, 24.0)),
            (
                "arc_warden_spark_wraith/04_2400ms",
                within(1.75, 105.0, 24.0),
            ),
        ],
    ),
];
