//! Permanent Scepter/Shard upgrade tracking (`Trigger::Bought`) and Shard ownership queries.

use super::{EffectStage, Parties, is_copy};
use crate::effects::{
    book::{AbilityLevels, Subject},
    missile::Figures,
};
use dotaoss_proto::{PlayerView, UnitView};
use gemdota2_assets::Trigger;

/// Whether `caster`'s owning player seat currently holds Aghanim's Shard.
pub(super) fn has_shard_for(players: &[PlayerView], caster: Option<&UnitView>) -> bool {
    let Some(owner) = caster.and_then(|u| u.owner) else {
        return false;
    };
    players
        .iter()
        .find(|p| p.slot == owner)
        .and_then(|p| p.upgrades())
        .is_some_and(|u| u.shard)
}

impl EffectStage {
    /// Fires `Trigger::Bought` cues once per seat when a hero first acquires Aghanim's Scepter
    /// or Shard through any state transition (shop purchase, component assembly, consumed blessing,
    /// Roshan drop, or demo toggle).
    ///
    /// Seen flags are monotonic across frames (cleared only on timeline cut/reset), so moving a
    /// Scepter to the backpack and back never replays the acquisition aura.
    pub(super) fn sync_upgrades(&mut self, figures: Figures<'_>, micros: i64, joins: bool) {
        let mut acquired = Vec::new();
        let has_scepter_cue = !self
            .book
            .of(Trigger::Bought, Subject::Item(dotaoss_core::SCEPTER_ITEM))
            .is_empty();
        for player in figures.around.frame.players() {
            let unit_scepter = player
                .unit
                .and_then(|id| figures.unit(Some(id)))
                .is_some_and(|u| u.upgrades.scepter);
            let has_scepter = unit_scepter || player.upgrades().is_some_and(|u| u.scepter_blessing);
            let has_shard = player.upgrades().is_some_and(|u| u.shard);
            let seen = self.known_upgrades.entry(player.slot).or_default();
            let newly_scepter = !joins && !seen.0 && has_scepter && has_scepter_cue;
            let newly_shard = !joins && !seen.1 && has_shard;
            if joins || !has_scepter || has_scepter_cue {
                seen.0 |= has_scepter;
            }
            seen.1 |= has_shard;
            let Some(unit_id) = player.unit else {
                continue;
            };
            if newly_scepter {
                acquired.push((unit_id, dotaoss_core::SCEPTER_ITEM));
            }
            if newly_shard {
                acquired.push((unit_id, dotaoss_core::SHARD_ITEM));
            }
        }
        let players = figures.around.frame.players();
        for (unit_id, item) in acquired {
            let unit = figures.unit(Some(unit_id));
            let parties = Parties {
                caster: Some(unit_id),
                bearer: Some(unit_id),
                is_copy: unit.is_some_and(is_copy),
                levels: AbilityLevels::of_unit(unit),
                has_shard: has_shard_for(players, unit),
                ..Parties::default()
            };
            self.start_cues(
                Trigger::Bought,
                Subject::Item(item),
                parties,
                None,
                [micros; 2],
            );
        }
    }
}
