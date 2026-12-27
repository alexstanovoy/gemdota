//! What the events of a match paid one player, for the coins heard and the numbers shown.
use dotaoss_proto::{EntityId, EventKind, Payment, SlotId, Team};

/// Whose purse `event` could have filled: the seat and the side a unit belongs to.
pub type Payee = (Option<SlotId>, Team);

/// The gold `event` earned the player of `seat` on the side of `team`, whether or not a full purse
/// took it. Every gold payout (including Bounty Runes via `GoldWhy::Rune`) arrives as `EventKind::Paid`.
pub fn gold_earned(
    event: &EventKind,
    (seat, _team): (SlotId, Team),
    _unit: impl Fn(EntityId) -> Option<Payee>,
) -> i32 {
    match event {
        EventKind::Paid {
            to,
            payment: Payment::Gold { gross, .. },
            ..
        } if *to == seat => (*gross).max(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{GoldWhy, ItemId, RuneKind};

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

    fn paid(to: SlotId, why: GoldWhy, gross: i32) -> EventKind {
        EventKind::Paid {
            to,
            team: if to == SEAT {
                Team::Radiant
            } else {
                Team::Dire
            },
            payment: Payment::Gold {
                amount: 0,
                gross,
                why,
            },
            from: Some(id(9)),
        }
    }

    #[test]
    fn a_last_hit_of_the_players_own_unit_pays_its_bounty() {
        assert_eq!(earned(&paid(SEAT, GoldWhy::KillBounty, 41)), 41);
    }

    #[test]
    fn the_kill_of_another_seat_or_of_a_creep_pays_the_player_nothing() {
        assert_eq!(earned(&paid(OTHER, GoldWhy::KillBounty, 41)), 0);
        assert_eq!(earned(&paid(SEAT, GoldWhy::KillBounty, 0)), 0);
    }

    #[test]
    fn a_breakdown_pays_each_seat_its_own_parts_past_a_full_purse() {
        let events = [
            paid(SEAT, GoldWhy::KillBounty, 200),
            paid(SEAT, GoldWhy::Assist, 50),
            paid(OTHER, GoldWhy::Assist, 70),
        ];
        let total: i32 = events.iter().map(earned).sum();
        assert_eq!(total, 250);
    }

    #[test]
    fn a_creep_turned_to_gold_pays_whoever_used_the_item() {
        let midas = |to: SlotId| paid(to, GoldWhy::Item(ItemId::HAND_OF_MIDAS), 160);
        assert_eq!(earned(&midas(SEAT)), 160);
        assert_eq!(earned(&midas(OTHER)), 0);
    }

    #[test]
    fn a_bounty_rune_pays_via_paid_gold_why_rune_without_double_counting_rune_activated() {
        let rune_paid = |to: SlotId, gross: i32| EventKind::Paid {
            to,
            team: if to == SEAT {
                Team::Radiant
            } else {
                Team::Dire
            },
            payment: Payment::Gold {
                amount: gross,
                gross,
                why: GoldWhy::Rune,
            },
            from: None,
        };
        let rune_activated = EventKind::RuneActivated {
            unit: id(3),
            kind: RuneKind::Bounty,
            bottled: false,
            gold: Some(40),
        };
        assert_eq!(earned(&rune_paid(SEAT, 40)), 40);
        assert_eq!(earned(&rune_paid(OTHER, 40)), 0);
        assert_eq!(earned(&rune_activated), 0);
    }
}
