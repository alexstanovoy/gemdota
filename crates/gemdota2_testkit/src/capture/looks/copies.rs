//! Illusions of every kind that build 7029 paints in a way of its own, as their own side sees them
//! and as the other one does.
use super::super::spells::{Aim, SpellStage, Still};
use super::{LookMoment, LookStage, aimed, change, change_of_victim};
use crate::capture::{CapturePerspective, FrameSpec};
use std::path::Path;

const fn copies(id: &'static str, caster: &'static str, during: u32) -> LookStage {
    LookStage {
        stays: true,
        ..change(id, caster, during, during)
    }
}

/// The caster stands beside its illusions but for the last, who has one of the enemy made.
pub const COPY_STAGES: [LookStage; 5] = [
    copies("naga_siren_mirror_image", "npc_dota_hero_naga_siren", 2200),
    copies("chaos_knight_phantasm", "npc_dota_hero_chaos_knight", 2200),
    LookStage {
        spell: aimed(DOPPELGANGERS.spell, Aim::At([150, 0])),
        ..DOPPELGANGERS
    },
    copies("terrorblade_conjure_image", TERRORBLADE, 1600),
    REFLECTION,
];

const TERRORBLADE: &str = "npc_dota_hero_terrorblade";
const DOPPELGANGERS: LookStage = copies(
    "phantom_lancer_doppelwalk",
    "npc_dota_hero_phantom_lancer",
    2600,
);
const REFLECTION: LookStage = {
    let stage = copies("terrorblade_reflection", TERRORBLADE, 1600);
    LookStage {
        spell: SpellStage {
            aim: Aim::At([50, 0]),
            stands: [-250, 0],
            victim: Some([50, 0]),
            ..stage.spell
        },
        ..stage
    }
};

const fn coat(id: &'static str, caster: &'static str) -> LookStage {
    copies(id, caster, 1300)
}

/// It looks away from the caster, as the game was filmed. The other way round its legs are in its own
/// shadow, and what paints it by the light that falls on it leaves them as they are.
const fn coat_of_victim(id: &'static str, caster: &'static str) -> LookStage {
    let look = change_of_victim(coat(id, caster), [250, 0]);
    LookStage {
        spell: SpellStage {
            looks_away: true,
            is_pinned: true,
            still: Still::Caster,
            is_even: true,
            ..look.spell
        },
        stays: true,
        ..look
    }
}

/// Other status effects that a body is painted by, of the caster or of the victim.
pub const COAT_STAGES: [LookStage; 5] = [
    coat_of_victim("pugna_decrepify", "npc_dota_hero_pugna"),
    coat_of_victim("slardar_amplify_damage", "npc_dota_hero_slardar"),
    coat("necrolyte_ghost_shroud", "npc_dota_hero_necrolyte"),
    coat("abaddon_borrowed_time", "npc_dota_hero_abaddon"),
    coat("life_stealer_rage", "npc_dota_hero_life_stealer"),
];

/// Whose eyes the illusions are seen with.
pub const SIDES: [(&str, CapturePerspective); 2] = [
    ("own", CapturePerspective::Radiant),
    ("other", CapturePerspective::Dire),
];

/// Before the spell and well after it, as one side sees them.
#[must_use]
pub fn copy_spec(stage: &LookStage, moment: LookMoment, side: usize, pack: &Path) -> FrameSpec {
    let (side, perspective) = SIDES[side];
    let spec = stage.spec(moment, pack);
    FrameSpec {
        id: format!("{}_{side}", spec.id),
        perspective,
        ..spec
    }
}
