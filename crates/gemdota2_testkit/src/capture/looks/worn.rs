//! Heroes as they stand, with all that their own items have about them: eyes that glow, blades that
//! burn, smoke and lightning.
use super::{LookMoment, LookStage, change};
use crate::capture::{
    FrameSpec,
    spells::{Showing, SpellStage},
};
use std::path::Path;

/// As near as the camera comes.
const NEAR: i32 = 16;

/// Turned to the camera, for the face to be seen.
const fn stands(id: &'static str, hero: &'static str) -> LookStage {
    let look = change(id, hero, 1000, 1000);
    LookStage {
        spell: SpellStage {
            showing: Some(Showing {
                levels: 1,
                boons: &[],
                falls: None,
            }),
            is_idle: true,
            ..look.spell
        },
        stays: true,
        ..look
    }
}

/// Each before it casts what gives the stage its name.
pub const WORN_STAGES: [LookStage; 6] = [
    stands("abaddon_borrowed_time", "npc_dota_hero_abaddon"),
    stands("arc_warden_tempest_double", "npc_dota_hero_arc_warden"),
    stands("nevermore_shadowraze1", "npc_dota_hero_nevermore"),
    stands("razor_plasma_field", "npc_dota_hero_razor"),
    stands("spectre_haunt", "npc_dota_hero_spectre"),
    stands("terrorblade_conjure_image", "npc_dota_hero_terrorblade"),
];

#[must_use]
pub fn worn_spec(stage: &LookStage, pack: &Path) -> FrameSpec {
    FrameSpec {
        zoom_steps: NEAR,
        ..stage.spec(LookMoment::Before, pack)
    }
}
