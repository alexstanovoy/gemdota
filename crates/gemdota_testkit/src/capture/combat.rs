//! Blows, bolts, links, traps and what attacks carry, each in a match of its own as build 7029 was
//! filmed on the same stage.
use super::spells::{
    Aim, Beginning, Bystander, Deed, Ready, SpellStage, Still, Then, against, spell as cast,
};

/// A spell with nobody about who minds it.
const fn spell(
    id: &'static str,
    caster: &'static str,
    stands: i32,
    aim: Aim,
    filmed: &'static [u32],
) -> SpellStage {
    SpellStage {
        still: Still::Everybody,
        is_even: true,
        ..cast(id, caster, stands, aim, filmed)
    }
}

const fn foe(hero: &'static str, stands: [i32; 2]) -> Bystander {
    Bystander {
        hero,
        is_enemy: true,
        stands,
    }
}

const fn friend(hero: &'static str, stands: [i32; 2]) -> Bystander {
    Bystander {
        is_enemy: false,
        ..foe(hero, stands)
    }
}

/// Close enough to the victim for a sweep, on both sides of it and behind. The game was filmed with
/// creeps there, so none of these burns or glows by itself.
const SWEPT: &[Bystander] = &[
    foe("npc_dota_hero_lion", [220, 110]),
    foe("npc_dota_hero_bounty_hunter", [240, -120]),
    foe("npc_dota_hero_sniper", [380, 20]),
];
/// Each nearest to the one before, for what leaps.
const APART: &[Bystander] = &[
    foe("npc_dota_hero_lion", [200, 200]),
    foe("npc_dota_hero_lina", [550, 120]),
    foe("npc_dota_hero_crystal_maiden", [350, -150]),
];
/// The one of them that a bolt leaps to first.
const FIRST_LEAP: usize = 0;
const ALLY: &[Bystander] = &[friend("npc_dota_hero_sven", [250, 60])];
/// The same places for a wave that leaps between friends.
const FRIENDS: &[Bystander] = &[
    friend("npc_dota_hero_sven", [0, 0]),
    friend("npc_dota_hero_lion", [200, 200]),
    friend("npc_dota_hero_lina", [550, 120]),
    friend("npc_dota_hero_crystal_maiden", [350, -150]),
];
/// When a blow, a shot or a bolt was filmed.
const BLOW: &[u32] = &[300, 400, 500, 600, 850];
const SHOT: &[u32] = &[250, 400, 550, 700, 900];
const CARRIED: &[u32] = &[300, 450, 600, 750, 900];
const BOLT: &[u32] = &[250, 550, 800, 1000, 1200];
/// The same for a bolt that an item lets go, after the blow that set it off.
const PROC: &[u32] = &[100, 300, 400, 600, 800, 1100];

/// How long a trap is looked at, and an attacker waited for whose blows set something off by chance.
const TRAPPED_TICKS: u32 = 390;

/// The caster attacks its victim from close by.
const fn blow(id: &'static str, caster: &'static str, ready: Ready) -> SpellStage {
    SpellStage {
        deed: Deed::Attack,
        ready,
        bystanders: SWEPT,
        still: Still::Nobody,
        ..against(spell(id, caster, -90, Aim::Victim, BLOW), [60, 0])
    }
}

/// The caster attacks its victim from afar.
const fn shot(caster: &'static str, ready: Ready) -> SpellStage {
    let id = match ready {
        Ready::Autocast(id) | Ready::Carried(id) => id,
        _ => panic!("nothing to carry"),
    };
    SpellStage {
        deed: Deed::Attack,
        ready,
        still: Still::Nobody,
        ..against(spell(id, caster, -350, Aim::Victim, SHOT), [250, 0])
    }
}

const fn bolt(id: &'static str, caster: &'static str) -> SpellStage {
    SpellStage {
        bystanders: APART,
        ..against(spell(id, caster, -350, Aim::Victim, BOLT), [0, 0])
    }
}

/// The caster attacks its victim from close by until a blow sets off what it carries.
const fn proc(id: &'static str, item: &'static str) -> SpellStage {
    SpellStage {
        deed: Deed::Attack,
        ready: Ready::Carried(item),
        begins: Beginning::ItemProc,
        still: Still::Nobody,
        bystanders: APART,
        recorded: TRAPPED_TICKS,
        ..against(
            spell(id, "npc_dota_hero_sven", -250, Aim::Victim, PROC),
            [-90, 0],
        )
    }
}

/// The same bolt, and whom it leaps to first dies of it.
const fn that_kills(id: &'static str, bolt: SpellStage, filmed: &'static [u32]) -> SpellStage {
    SpellStage {
        id,
        deed: match bolt.deed {
            Deed::Ability(_) => Deed::Ability(bolt.id),
            deed => deed,
        },
        frail: Some(FIRST_LEAP),
        filmed,
        ..bolt
    }
}

const ARC_LIGHTNING: SpellStage = bolt("zuus_arc_lightning", "npc_dota_hero_zuus");
const FADE_BOLT: SpellStage = bolt("rubick_fade_bolt", "npc_dota_hero_rubick");
const CHAIN_LIGHTNING: SpellStage = bolt(
    "harpy_storm_chain_lightning",
    "npc_dota_neutral_harpy_storm",
);
const MJOLLNIR: SpellStage = proc("item_mjollnir_chain", "item_mjollnir");
const MAELSTROM: SpellStage = proc("item_maelstrom_chain", "item_maelstrom");

/// How fast whoever walks into a trap was filmed.
const PACE: i32 = 500;
/// How many ticks after the order a victim walks off with what has latched on to it, once the game
/// is no longer looked at beside it. The stages go on for as long as [`WALK_TICKS`] after that.
pub const WALKS_OFF: [(&str, u32); 2] =
    [("grimstroke_ink_creature", 112), ("weaver_the_swarm", 158)];
pub const WALK_TICKS: u32 = 40;

/// What hangs on a victim that looks away from the caster, and later walks on that way.
const fn hanging(stage: SpellStage, walks_off: (&str, u32)) -> SpellStage {
    let (_, at) = walks_off;
    SpellStage {
        looks_away: true,
        is_pinned: true,
        then: Some((at, Then::WalkOff([1000, 0]))),
        recorded: at + WALK_TICKS,
        ..stage
    }
}

pub const COMBAT_STAGES: [SpellStage; 46] = [
    cast(
        "pangolier_gyroshell",
        "npc_dota_hero_pangolier",
        -350,
        Aim::Nothing,
        &[600, 1300, 1600, 2000, 2400, 3000],
    ),
    SpellStage {
        deed: Deed::Ability("sniper_shrapnel"),
        ..spell(
            "sniper_shrapnel_rain",
            "npc_dota_hero_sniper",
            -350,
            Aim::At([100, 0]),
            &[1000, 1800, 2500, 4000],
        )
    },
    spell(
        "alchemist_acid_spray",
        "npc_dota_hero_alchemist",
        -400,
        Aim::At([100, 0]),
        &[600, 1200, 2000, 3000],
    ),
    spell(
        "viper_nethertoxin",
        "npc_dota_hero_viper",
        -400,
        Aim::At([100, 0]),
        &[600, 1200, 2000, 3000],
    ),
    spell(
        "razor_eye_of_the_storm",
        "npc_dota_hero_razor",
        0,
        Aim::Nothing,
        &[600, 1200, 2000, 3000],
    ),
    SpellStage {
        stands: [-500, -150],
        bystanders: &[foe("npc_dota_hero_lion", [400, -150])],
        ..against(
            spell(
                "grimstroke_soul_chain",
                "npc_dota_hero_grimstroke",
                -500,
                Aim::Victim,
                &[400, 800, 1200, 2000, 3500],
            ),
            [100, 150],
        )
    },
    SpellStage {
        bystanders: ALLY,
        ..spell(
            "wisp_tether",
            "npc_dota_hero_wisp",
            -300,
            Aim::Bystander,
            &[300, 600, 1200, 2000],
        )
    },
    against(
        spell(
            "pugna_life_drain",
            "npc_dota_hero_pugna",
            -300,
            Aim::Victim,
            &[400, 800, 1500, 2500],
        ),
        [250, 60],
    ),
    SpellStage {
        deed: Deed::Ability("pugna_life_drain"),
        bystanders: ALLY,
        ..spell(
            "pugna_life_give",
            "npc_dota_hero_pugna",
            -300,
            Aim::Bystander,
            &[],
        )
    },
    // He attacks whom he holds.
    SpellStage {
        still: Still::Victim,
        ..against(
            spell(
                "razor_static_link",
                "npc_dota_hero_razor",
                -250,
                Aim::Victim,
                &[400, 800, 1500, 3000],
            ),
            [200, 60],
        )
    },
    hanging(
        against(
            spell(
                "grimstroke_ink_creature",
                "npc_dota_hero_grimstroke",
                -450,
                Aim::Victim,
                &[400, 700, 1000, 1600, 2400, 3500],
            ),
            [100, 0],
        ),
        WALKS_OFF[0],
    ),
    hanging(
        against(
            spell(
                "weaver_the_swarm",
                "npc_dota_hero_weaver",
                -450,
                Aim::At([500, 0]),
                &[400, 800, 1200, 1800, 3000, 5000],
            ),
            [150, 0],
        ),
        WALKS_OFF[1],
    ),
    blow(
        "item_bfury_cleave",
        "npc_dota_hero_sven",
        Ready::Carried("item_bfury"),
    ),
    blow(
        "sven_great_cleave",
        "npc_dota_hero_sven",
        Ready::Learned("sven_great_cleave"),
    ),
    blow(
        "magnataur_empower",
        "npc_dota_hero_magnataur",
        Ready::Learned("magnataur_empower"),
    ),
    blow(
        "kunkka_tidebringer",
        "npc_dota_hero_kunkka",
        Ready::Autocast("kunkka_tidebringer"),
    ),
    MJOLLNIR,
    that_kills("item_mjollnir_chain_kill", MJOLLNIR, PROC),
    MAELSTROM,
    that_kills("item_maelstrom_chain_kill", MAELSTROM, &[]),
    ARC_LIGHTNING,
    that_kills("zuus_arc_lightning_kill", ARC_LIGHTNING, BOLT),
    FADE_BOLT,
    that_kills("rubick_fade_bolt_kill", FADE_BOLT, &[]),
    CHAIN_LIGHTNING,
    that_kills("harpy_storm_chain_lightning_kill", CHAIN_LIGHTNING, &[]),
    SpellStage {
        bystanders: FRIENDS,
        ..spell(
            "dazzle_shadow_wave",
            "npc_dota_hero_dazzle",
            -350,
            Aim::Bystander,
            &[400, 500, 600, 750, 900, 1100],
        )
    },
    SpellStage {
        deed: Deed::Ability("pudge_meat_hook"),
        ..spell(
            "pudge_meat_hook_missed",
            "npc_dota_hero_pudge",
            -500,
            Aim::At([500, 0]),
            &[400, 700, 1000, 1300, 1600, 2000],
        )
    },
    spell(
        "pudge_flesh_heap",
        "npc_dota_hero_pudge",
        0,
        Aim::Nothing,
        &[200, 600, 1200, 2500, 4500],
    ),
    SpellStage {
        recorded: TRAPPED_TICKS,
        ..spell(
            "arc_warden_spark_wraith",
            "npc_dota_hero_arc_warden",
            -350,
            Aim::At([150, 0]),
            &[400, 1000, 1800, 2400, 3500, 6000, 12_000],
        )
    },
    SpellStage {
        deed: Deed::Approach([100, 0]),
        still: Still::Nobody,
        ready: Ready::Cast("arc_warden_spark_wraith", Aim::At([150, 0])),
        pace: Some(PACE),
        ..against(
            spell(
                "arc_warden_spark_wraith_caught",
                "npc_dota_hero_arc_warden",
                -350,
                Aim::Nothing,
                &[500, 900, 1200, 1500, 1800, 2500],
            ),
            [900, 0],
        )
    },
    SpellStage {
        recorded: TRAPPED_TICKS,
        ..spell(
            "techies_land_mines",
            "npc_dota_hero_techies",
            -200,
            Aim::At([100, 0]),
            &[400, 1000, 1800, 2500, 4000, 8000],
        )
    },
    SpellStage {
        deed: Deed::Approach([100, 0]),
        still: Still::Caster,
        ready: Ready::Cast("techies_land_mines", Aim::At([100, 0])),
        pace: Some(PACE),
        ..against(
            spell(
                "techies_land_mines_blast",
                "npc_dota_hero_techies",
                -200,
                Aim::Nothing,
                &[800, 1200, 1500, 1800, 2400, 3000],
            ),
            [650, 0],
        )
    },
    SpellStage {
        recorded: TRAPPED_TICKS,
        ..spell(
            "templar_assassin_psionic_trap",
            "npc_dota_hero_templar_assassin",
            -250,
            Aim::At([150, 0]),
            &[400, 1000, 2000, 4000, 6000, 10_000],
        )
    },
    shot(
        "npc_dota_hero_silencer",
        Ready::Autocast("silencer_glaives_of_wisdom"),
    ),
    shot(
        "npc_dota_hero_clinkz",
        Ready::Autocast("clinkz_searing_arrows"),
    ),
    shot(
        "npc_dota_hero_drow_ranger",
        Ready::Autocast("drow_ranger_frost_arrows"),
    ),
    shot(
        "npc_dota_hero_obsidian_destroyer",
        Ready::Autocast("obsidian_destroyer_arcane_orb"),
    ),
    shot(
        "npc_dota_hero_viper",
        Ready::Autocast("viper_poison_attack"),
    ),
    shot(
        "npc_dota_hero_huskar",
        Ready::Autocast("huskar_burning_spear"),
    ),
    shot(
        "npc_dota_hero_enchantress",
        Ready::Autocast("enchantress_impetus"),
    ),
    SpellStage {
        victim: Some([100, 0]),
        filmed: &[500, 650, 800, 1000, 1300],
        ..shot(
            "npc_dota_hero_jakiro",
            Ready::Autocast("jakiro_liquid_fire"),
        )
    },
    SpellStage {
        filmed: CARRIED,
        ..shot(
            "npc_dota_hero_drow_ranger",
            Ready::Carried("item_desolator"),
        )
    },
    SpellStage {
        filmed: CARRIED,
        ..shot("npc_dota_hero_drow_ranger", Ready::Carried("item_skadi"))
    },
    SpellStage {
        deed: Deed::Item("item_lotus_orb"),
        bystanders: ALLY,
        ..spell(
            "item_lotus_orb",
            "npc_dota_hero_kunkka",
            -300,
            Aim::Bystander,
            &[],
        )
    },
    SpellStage {
        filmed: &[],
        bystanders: &[],
        ..blow("lycan_pack_hunter", "npc_dota_hero_lycan", Ready::Nothing)
    },
];

/// Every hero that has a part in a fight, by its asset key.
#[must_use]
pub fn staged_heroes() -> Vec<String> {
    let there = COMBAT_STAGES.iter().flat_map(|stage| {
        let bystanders = stage.bystanders.iter().map(|bystander| bystander.hero);
        bystanders.chain([stage.caster, SpellStage::VICTIM])
    });
    let heroes = there.filter(|key| dotaoss_core::hero_by_key(key).is_some());
    heroes.map(str::to_owned).collect()
}
