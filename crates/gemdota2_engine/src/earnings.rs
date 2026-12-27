//! What the events of a match paid one player, for the coins heard and the numbers shown.
use dotaoss_core::{UseSpec, item_def};
use dotaoss_proto::{EntityId, EventKind, SlotId, Team};

/// Whose purse `event` could have filled: the seat and the side a unit belongs to.
pub type Payee = (Option<SlotId>, Team);

/// The gold `event` earned the player of `seat` on the side of `team`, whether or not a full purse
/// took it. Without a breakdown of who was paid, the bounty is the last hitter's.
pub fn gold_earned(
    event: &EventKind,
    (seat, team): (SlotId, Team),
    unit: impl Fn(EntityId) -> Option<Payee>,
) -> i32 {
    match event {
        EventKind::Died {
            awards: Some(awards),
            ..
        } => {
            let own = awards.iter().filter(|award| award.recipient == seat);
            own.map(|award| award.gross.max(0))
                .fold(0, i32::saturating_add)
        }
        EventKind::Died {
            killer: Some(killer),
            bounty_gross: Some(gold),
            ..
        } => {
            let owner = unit(*killer).and_then(|(owner, _)| owner);
            i32::from(*gold) * i32::from(owner == Some(seat))
        }
        // What an item turns a creep into is told by its use, for the creep itself is worth nothing.
        EventKind::ItemUsed {
            caster: Some(caster),
            item,
            ..
        } => {
            let turned = item_def(*item).filter(|def| matches!(def.effect, UseSpec::Transmute));
            let gold = turned.map_or(0, |def| def.value_int("bonus_gold"));
            let owner = unit(*caster).and_then(|(owner, _)| owner);
            gold * i32::from(owner == Some(seat))
        }
        // A bounty rune pays every hero of the side that took it.
        EventKind::RuneActivated {
            unit: taker,
            gold: Some(gold),
            ..
        } => {
            let side = unit(*taker).map(|(_, team)| team);
            (*gold).max(0) * i32::from(side == Some(team))
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{boxed::Box, vec, vec::Vec};
    use dotaoss_proto::{GoldAward, GoldAwardKind, RuneKind};

    const SEAT: SlotId = SlotId::of::<0>();
    const OTHER: SlotId = SlotId::of::<5>();

    fn id(index: u32) -> EntityId {
        EntityId::new(index, 1)
    }

    fn earned(event: &EventKind) -> i32 {
        gold_earned(event, (SEAT, Team::Radiant), |unit| match unit.index() {
            1 => Some((Some(SEAT), Team::Radiant)),
            2 => Some((Some(OTHER), Team::Dire)),
            // A creep of the own side, which nobody owns.
            3 => Some((None, Team::Radiant)),
            _ => None,
        })
    }

    fn fall(killer: u32, bounty: Option<u16>, awards: Option<Vec<GoldAward>>) -> EventKind {
        EventKind::Died {
            unit: id(9),
            killer: Some(id(killer)),
            denied: false,
            gold: 0,
            bounty: Some(0),
            assists: 0,
            awards: awards.map(Box::new),
            credited_hero: None,
            bounty_gross: bounty,
        }
    }

    fn award(recipient: SlotId, kind: GoldAwardKind, gross: i32) -> GoldAward {
        GoldAward {
            recipient,
            team: Team::Radiant,
            kind,
            amount: 0,
            gross,
        }
    }

    #[test]
    fn a_last_hit_of_the_players_own_unit_pays_its_bounty() {
        assert_eq!(earned(&fall(1, Some(41), None)), 41);
    }

    #[test]
    fn the_kill_of_another_seat_or_of_a_creep_pays_the_player_nothing() {
        let others = [2, 3, 7].map(|killer| earned(&fall(killer, Some(41), None)));
        assert_eq!(others, [0; 3]);
        assert_eq!(earned(&fall(1, None, None)), 0);
    }

    #[test]
    fn a_breakdown_pays_each_seat_its_own_parts_past_a_full_purse() {
        let awards = vec![
            award(SEAT, GoldAwardKind::KillBounty, 200),
            award(SEAT, GoldAwardKind::AssistGold, 50),
            award(OTHER, GoldAwardKind::AssistGold, 70),
        ];
        // The killer is another's: an assist is paid all the same.
        assert_eq!(earned(&fall(2, Some(200), Some(awards))), 250);
    }

    #[test]
    fn a_creep_turned_to_gold_pays_whoever_used_the_item() {
        let used = |caster: u32, item: &str| EventKind::ItemUsed {
            caster: Some(id(caster)),
            item: dotaoss_core::item_by_key(item).expect("a stock item"),
            at: None,
            target: Some(id(9)),
        };
        assert_eq!(earned(&used(1, "item_hand_of_midas")), 160);
        assert_eq!(earned(&used(2, "item_hand_of_midas")), 0);
        assert_eq!(earned(&used(1, "item_force_staff")), 0);
    }

    #[test]
    fn a_bounty_rune_pays_the_whole_side_that_took_it() {
        let rune = |taker: u32, gold: Option<i32>| EventKind::RuneActivated {
            unit: id(taker),
            kind: RuneKind::Bounty,
            bottled: false,
            gold,
        };
        assert_eq!(earned(&rune(3, Some(40))), 40);
        assert_eq!(earned(&rune(2, Some(40))), 0);
        assert_eq!(earned(&rune(1, None)), 0);
    }
}
