//! What the player asked for and does not get: the line that says why, and its sound.
use crate::Client;
use dotaoss_proto::{RejectReason, StatusFlags};
use gemdota2_engine::api::{AppError, CastSlot, InputError, Instant, Unready};
use gemdota2_feed::{Fault, MatchError};

/// Our own line, for as long as a broken connection is being made again.
pub(crate) const RECONNECTING: &str = "DotaOSS_Connection_Reconnecting";

/// The stock line for `reason`, of an order that used an `item` or did not, by a unit in the state
/// of `statuses`. Stock has none for what no order of its interface can run into.
fn line(reason: RejectReason, item: bool, statuses: StatusFlags) -> Option<&'static str> {
    let held = |flag: u32| statuses.bits & flag != 0;
    Some(match reason {
        RejectReason::HeroDead => "dota_hud_error_unit_dead",
        RejectReason::UnknownTarget => "dota_hud_error_no_target",
        RejectReason::WrongTargetKind => "dota_hud_error_cant_cast_on_other",
        RejectReason::OnCooldown if item => "dota_hud_error_item_in_cooldown",
        RejectReason::OnCooldown => "dota_hud_error_ability_in_cooldown",
        RejectReason::NotEnoughMana => "dota_hud_error_not_enough_mana",
        RejectReason::NotEnoughGold => "dota_hud_error_not_enough_gold",
        RejectReason::EmptySlot if item => "dota_hud_error_item_not_in_unit_inventory",
        RejectReason::EmptySlot => "dota_hud_error_ability_is_hidden",
        RejectReason::NotCastable => "dota_hud_error_ability_inactive",
        RejectReason::NotLearned => "dota_hud_error_ability_not_learned",
        RejectReason::NoCharges => "dota_hud_error_no_charges",
        RejectReason::NotReady | RejectReason::ItemRestricted if item => {
            "dota_hud_error_item_muted"
        }
        RejectReason::Disabled if item && held(StatusFlags::MUTED) => "dota_hud_error_unit_muted",
        RejectReason::Disabled if !item && held(StatusFlags::SILENCED) => {
            "dota_hud_error_unit_silenced"
        }
        RejectReason::Disabled if held(StatusFlags::STUNNED) => {
            "dota_hud_error_unit_command_restricted"
        }
        RejectReason::Disabled if held(StatusFlags::ROOTED) => {
            "dota_hud_error_ability_disabled_by_root"
        }
        RejectReason::Disabled if held(StatusFlags::LEASHED) => {
            "dota_hud_error_ability_disabled_by_tether"
        }
        RejectReason::Disabled | RejectReason::NotYourUnit => {
            "dota_hud_error_unit_command_restricted"
        }
        RejectReason::NotAtShop => "dota_hud_error_cant_sell_shop_not_in_range",
        RejectReason::InventoryFull => "dota_hud_error_cant_purchase_inventory_full",
        RejectReason::NotYourItem | RejectReason::Unsellable => "dota_hud_error_cant_sell_item",
        RejectReason::ClosedGround => "dota_hud_error_cant_cast_here",
        RejectReason::NotInBag => "dota_hud_error_item_cant_be_used_from_stash",
        RejectReason::OutOfStock => "dota_hud_error_item_out_of_stock",
        RejectReason::CannotLearn => "dota_hud_error_ability_cant_upgrade_no_points",
        RejectReason::QueueFull => "dota_hud_error_queue_full",
        RejectReason::HoldsRune => "dota_hud_error_item_cant_be_dropped",
        RejectReason::NoScanCharge => "dota_hud_error_cant_radar",
        _ => return None,
    })
}

impl Client {
    /// What was asked of `slot` is turned down for `reason`.
    pub(crate) fn refuse(&mut self, at: Instant, slot: Option<CastSlot>, reason: RejectReason) {
        let item = matches!(slot, Some(CastSlot::Item(_)));
        let snap = self.session.snapshot(at);
        let hero = crate::audio::own_hero(&snap);
        let frame = snap.frame.as_ref();
        let unit = frame.and_then(|frame| frame.unit(snap.selected_unit.or(hero)?));
        let observed = unit.map(|unit| unit.observation());
        let statuses = observed.map_or(StatusFlags::default(), |unit| unit.statuses);
        let is_unready = matches!(
            reason,
            RejectReason::OnCooldown | RejectReason::NotEnoughMana
        );
        let unready = slot.filter(|_| is_unready).and_then(|slot| {
            let (seat, rate) = (snap.authority.seat?, frame?.rate());
            Unready::of(observed?, seat, slot, rate)
        });
        self.audio.refuse(reason, item, hero);
        if let Some((hud, unready)) = self.hud.match_hud_mut().zip(unready) {
            hud.tell_unready(at, self.cursor, unready);
        }
        if let Some(line) = line(reason, item, statuses) {
            self.notify(at, line);
        }
    }

    /// The client turned an order down before any server saw it. That is told like a refusal.
    pub(crate) fn deny(&mut self, at: Instant, slot: Option<CastSlot>, error: &MatchError) {
        match error {
            MatchError::App(AppError::Session(Fault::Illegal(reason))) => {
                self.refuse(at, slot, *reason);
            }
            MatchError::App(AppError::Input(InputError::LinkLost)) => {
                self.audio.press("cancel");
                self.notify(at, RECONNECTING);
            }
            // The order named something the player cannot act on or no longer sees.
            MatchError::App(AppError::Input(_)) => self.audio.press("cancel"),
            _ => {}
        }
    }

    /// The cursor pointed at nothing that what is being cast can be aimed at.
    pub(crate) fn miss(&mut self, at: Instant, error: InputError) {
        let line = match error {
            InputError::InvalidTarget => "dota_hud_error_no_target",
            InputError::NoTree => "dota_hud_error_must_target_tree",
            _ => return,
        };
        self.audio.press("cancel");
        self.notify(at, line);
    }

    pub(crate) fn notify(&mut self, at: Instant, line: &str) {
        let told = self.hud.match_hud_mut().map(|hud| hud.notify(at, line));
        if let Some(Err(_)) = told {
            self.input_errors = self.input_errors.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(reason: RejectReason, item: bool, bits: u32) -> Option<&'static str> {
        let statuses = StatusFlags { bits };
        line(reason, item, statuses)
    }

    #[test]
    fn a_unit_that_is_held_is_told_what_holds_it() {
        let held = |item, bits| told(RejectReason::Disabled, item, bits).unwrap();
        assert_eq!(held(true, StatusFlags::MUTED), "dota_hud_error_unit_muted");
        assert_eq!(
            held(false, StatusFlags::SILENCED),
            "dota_hud_error_unit_silenced"
        );
        assert_eq!(
            held(true, StatusFlags::STUNNED),
            "dota_hud_error_unit_command_restricted"
        );
        assert_eq!(
            held(true, StatusFlags::ROOTED),
            "dota_hud_error_ability_disabled_by_root"
        );
    }

    #[test]
    fn an_item_is_refused_in_the_words_for_items() {
        let used = |reason| told(reason, true, 0);
        assert_eq!(
            used(RejectReason::OnCooldown),
            Some("dota_hud_error_item_in_cooldown")
        );
        assert_eq!(
            used(RejectReason::EmptySlot),
            Some("dota_hud_error_item_not_in_unit_inventory")
        );
        assert_eq!(
            used(RejectReason::NotReady),
            Some("dota_hud_error_item_muted")
        );
        assert_eq!(
            told(RejectReason::OnCooldown, false, 0),
            Some("dota_hud_error_ability_in_cooldown")
        );
    }

    #[test]
    fn what_no_order_of_the_interface_runs_into_has_no_line() {
        assert_eq!(told(RejectReason::BadVersion, false, 0), None);
    }
}
