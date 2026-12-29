//! Every row of the table of forms, each brought about as a match brings it about, and what is left
//! of some who die in one.
use super::super::spells::{Aim, Deed, Faller, Showing, SpellStage, Then};
use super::{LookMoment, LookStage, change};
use crate::capture::{CameraTarget, FrameSpec};
use std::path::Path;

/// What gives a form and from which of its levels on, as its row says, and where that is seen.
#[derive(Clone, Copy, Debug)]
pub struct RowStage {
    pub cause: &'static str,
    pub level: u8,
    pub look: LookStage,
}

/// As many levels as there are.
const ALL: u8 = u8::MAX;
const SCEPTER: &[&str] = &["item_ultimate_scepter"];
const SHARD: &[&str] = &["item_aghanims_shard"];
const TINY: &str = "npc_dota_hero_tiny";
const DRAGON_KNIGHT: &str = "npc_dota_hero_dragon_knight";
const NIGHT_STALKER: &str = "npc_dota_hero_night_stalker";
/// Whoever holds an item.
const HOLDER: &str = "npc_dota_hero_lion";

/// Of a caster by itself, some milliseconds after it does something.
const fn turned(id: &'static str, caster: &'static str, deed: Deed, during: u32) -> LookStage {
    let look = change(id, caster, during, during);
    LookStage {
        spell: SpellStage {
            deed,
            looks_away: true,
            showing: Some(Showing {
                levels: ALL,
                boons: &[],
                falls: None,
            }),
            ..look.spell
        },
        ..look
    }
}

/// With so many levels of its ability, and these taken in before.
const fn grown(look: LookStage, levels: u8, boons: &'static [&'static str]) -> LookStage {
    LookStage {
        spell: SpellStage {
            showing: Some(Showing {
                levels,
                boons,
                falls: None,
            }),
            ..look.spell
        },
        ..look
    }
}

/// Of the enemy, who stands in the middle of the stage.
const fn suffered(id: &'static str, caster: &'static str, deed: Deed) -> LookStage {
    let look = turned(id, caster, deed, 1500);
    LookStage {
        spell: SpellStage {
            aim: Aim::Victim,
            stands: [-300, 0],
            victim: Some([0, 0]),
            ..look.spell
        },
        changes_victim: true,
        ..look
    }
}

const fn dragon(id: &'static str, levels: u8, boons: &'static [&'static str]) -> LookStage {
    let deed = Deed::Ability("dragon_knight_elder_dragon_form");
    grown(turned(id, DRAGON_KNIGHT, deed, 3200), levels, boons)
}

const fn grows(id: &'static str, levels: u8) -> LookStage {
    grown(
        turned(id, TINY, Deed::Learn("tiny_grow"), 2400),
        levels,
        &[],
    )
}

const TRUE_FORM: LookStage = turned(
    "form_lone_druid",
    "npc_dota_hero_lone_druid",
    Deed::Ability("lone_druid_true_form"),
    3200,
);
const GOLEM: LookStage = turned(
    "form_undying",
    "npc_dota_hero_undying",
    Deed::Ability("undying_flesh_golem"),
    3200,
);
const DEMON: LookStage = turned(
    "form_terrorblade",
    "npc_dota_hero_terrorblade",
    Deed::Ability("terrorblade_metamorphosis"),
    3200,
);
/// He puts himself in there.
const BOXED: LookStage = {
    let deed = Deed::Ability("ringmaster_the_box");
    let look = turned("form_box", "npc_dota_hero_ringmaster", deed, 1600);
    LookStage {
        spell: SpellStage {
            aim: Aim::Caster,
            ..look.spell
        },
        ..look
    }
};
const NIGHTFALL: LookStage = turned("form_night", NIGHT_STALKER, Deed::Nightfall, 2400);
const HEXED: LookStage = suffered("form_hexed", HOLDER, Deed::Hex);
const GROWN: LookStage = grows("form_tiny_3", 3);

/// The same night with him elsewhere.
const NIGHT_WITHOUT: LookStage = LookStage {
    spell: SpellStage {
        id: "form_night_elsewhere",
        stands: [-2000, 0],
        ..NIGHTFALL.spell
    },
    ..NIGHTFALL
};

impl RowStage {
    /// The bare ground at a place of the stage, in the light that the form is seen in.
    #[must_use]
    pub fn ground(&self, at: [i32; 2], pack: &Path) -> FrameSpec {
        let ground = LookStage::ground(self.look.spell.id, at, pack);
        if matches!(self.look.spell.deed, Deed::Nightfall) {
            FrameSpec {
                id: ground.id,
                camera: CameraTarget::FocusPoint(at),
                ..NIGHT_WITHOUT.spec(LookMoment::During, pack)
            }
        } else {
            ground
        }
    }
}

const fn row(cause: &'static str, level: u8, look: LookStage) -> RowStage {
    RowStage { cause, level, look }
}

pub const ROW_STAGES: [RowStage; 23] = [
    row(
        "modifier_bex_howling_mass",
        1,
        turned(
            "form_bex",
            "npc_dota_hero_bex",
            Deed::Ability("bex_howling_mass"),
            3200,
        ),
    ),
    row(DRAGON_FORM, 1, dragon("form_dragon_1", 1, &[])),
    row(DRAGON_FORM, 2, dragon("form_dragon_2", 2, &[])),
    row(DRAGON_FORM, 3, dragon("form_dragon_3", 3, &[])),
    row(DRAGON_FORM, 4, dragon("form_dragon_4", 3, SCEPTER)),
    row("modifier_hexxed", 1, HEXED),
    row(
        "modifier_lion_voodoo",
        1,
        suffered("form_frog", HOLDER, Deed::Ability("lion_voodoo")),
    ),
    row("modifier_lone_druid_true_form", 1, TRUE_FORM),
    row(
        "modifier_lycan_shapeshift",
        1,
        turned(
            "form_lycan",
            "npc_dota_hero_lycan",
            Deed::Ability("lycan_shapeshift"),
            3200,
        ),
    ),
    row(
        "modifier_monkey_king_transform",
        1,
        turned(
            "form_monkey_king",
            "npc_dota_hero_monkey_king",
            Deed::Ability("monkey_king_mischief"),
            2300,
        ),
    ),
    row(
        "modifier_muerta_pierce_the_veil_buff",
        1,
        turned(
            "form_muerta",
            "npc_dota_hero_muerta",
            Deed::Ability("muerta_pierce_the_veil"),
            3200,
        ),
    ),
    row(
        "modifier_nyx_assassin_burrow",
        1,
        grown(
            turned(
                "form_nyx_assassin",
                "npc_dota_hero_nyx_assassin",
                Deed::Ability("nyx_assassin_burrow"),
                3200,
            ),
            ALL,
            SCEPTER,
        ),
    ),
    row(
        "modifier_pangolier_gyroshell",
        1,
        turned(
            "form_pangolier",
            "npc_dota_hero_pangolier",
            Deed::Ability("pangolier_gyroshell"),
            2300,
        ),
    ),
    row(
        "modifier_pangolier_rollup",
        1,
        grown(
            turned(
                "form_rolled_up",
                "npc_dota_hero_pangolier",
                Deed::Ability("pangolier_rollup"),
                600,
            ),
            ALL,
            SHARD,
        ),
    ),
    row("modifier_ringmaster_the_box_buff", 1, BOXED),
    row(
        "modifier_shadow_shaman_voodoo",
        1,
        suffered(
            "form_chicken",
            "npc_dota_hero_shadow_shaman",
            Deed::Ability("shadow_shaman_voodoo"),
        ),
    ),
    row(
        "modifier_sheepstick_debuff",
        1,
        suffered("form_pig", HOLDER, Deed::Item("item_sheepstick")),
    ),
    row("modifier_terrorblade_metamorphosis", 1, DEMON),
    row("modifier_undying_flesh_golem", 1, GOLEM),
    row("tiny_grow", 1, grows("form_tiny_1", 1)),
    row("tiny_grow", 2, grows("form_tiny_2", 2)),
    row("tiny_grow", 3, GROWN),
    row("night_stalker_hunter_in_the_night", 1, NIGHTFALL),
];
const DRAGON_FORM: &str = "modifier_dragon_knight_dragon_form";

/// Somebody who dies in a form.
#[derive(Clone, Copy, Debug)]
pub struct CorpseStage {
    pub look: LookStage,
    /// Whether build 7029 has the body lie there in the form.
    pub keeps_form: bool,
}

/// How many ticks after the order they die, and how many milliseconds after it they are looked at.
/// By then they lie on the ground, and have yet to sink into it. Undying is up again two seconds
/// after he has died.
const FALLS: u32 = 100;
const LIES: u32 = 4900;

const fn corpse(
    id: &'static str,
    look: LookStage,
    faller: Faller,
    keeps_form: bool,
) -> CorpseStage {
    let Some(showing) = look.spell.showing else {
        panic!("a stage that shows somebody");
    };
    let showing = Showing {
        falls: Some((faller, FALLS)),
        ..showing
    };
    CorpseStage {
        look: LookStage {
            spell: SpellStage {
                id,
                showing: Some(showing),
                recorded: LIES / 1000 * 30 + 60,
                ..look.spell
            },
            after: LIES,
            // The camera of a seat leaves its hero as that dies.
            stays: true,
            ..look
        },
        keeps_form,
    }
}

/// Day breaks over the last one before it is looked at, which changes the light and not the body.
pub const CORPSE_STAGES: [CorpseStage; 6] = [
    corpse("corpse_lone_druid", TRUE_FORM, Faller::Caster, true),
    corpse("corpse_undying", GOLEM, Faller::Caster, true),
    corpse("corpse_terrorblade", DEMON, Faller::Caster, false),
    corpse("corpse_hexed", HEXED, Faller::Victim, false),
    corpse("corpse_tiny", GROWN, Faller::Caster, true),
    corpse(
        "corpse_night_stalker",
        LookStage {
            spell: SpellStage {
                then: Some((FALLS + 20, Then::Dawn)),
                ..NIGHTFALL.spell
            },
            ..NIGHTFALL
        },
        Faller::Caster,
        true,
    ),
];

impl CorpseStage {
    /// The same without the form.
    #[must_use]
    pub fn plain(&self) -> LookStage {
        LookStage {
            spell: self.look.spell.untouched(),
            ..self.look
        }
    }

    /// Of the frame, and of the one of the same body without the form.
    #[must_use]
    pub fn names(&self) -> [String; 2] {
        let name = self.look.name(LookMoment::After);
        [name.clone(), format!("{name}_plain")]
    }
}
