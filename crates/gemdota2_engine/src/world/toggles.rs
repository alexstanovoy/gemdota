//! The items that their bearers have switched off. The view of an item does not tell that, but each
//! use of one is told, and every one of them is on when its hero gets it.
use alloc::collections::BTreeSet;
use dotaoss_core::UseSpec;
use dotaoss_proto::{EntityId, EventKind, ItemId, WorldView};

/// More than a match can have of them.
const MAX_SWITCHED_OFF: usize = 256;

#[derive(Clone, Debug, Default)]
pub(crate) struct Toggles(BTreeSet<(EntityId, ItemId)>);

impl Toggles {
    /// Whether `bearer` was seen to switch this item off and not on again.
    pub fn is_off(&self, bearer: EntityId, item: ItemId) -> bool {
        self.0.contains(&(bearer, item))
    }

    /// Whether `events` or what is in sight changes anything, which is rarely so.
    pub fn is_changed_by(&self, view: &WorldView, events: &[EventKind]) -> bool {
        events.iter().any(|event| switched(event).is_some())
            || self.0.iter().any(|&(id, item)| !is_known(view, id, item))
    }

    pub fn record(&mut self, view: &WorldView, events: &[EventKind]) {
        self.0.retain(|&(id, item)| is_known(view, id, item));
        for switch in events.iter().filter_map(switched) {
            let is_on_again = self.0.remove(&switch);
            let has_room = self.0.len() < MAX_SWITCHED_OFF;
            if !is_on_again && has_room && is_known(view, switch.0, switch.1) {
                self.0.insert(switch);
            }
        }
    }
}

/// Whether every switch of the item is told: its bearer is in sight with it, or is a hero that is not
/// in the world for a while.
fn is_known(view: &WorldView, bearer: EntityId, item: ItemId) -> bool {
    let Some(unit) = view.unit(bearer) else {
        return view
            .players
            .iter()
            .any(|player| player.unit == Some(bearer));
    };
    let mut carried = unit.items.iter().flatten().map(|held| held.id);
    carried.any(|held| held == item) || unit.neutral.is_some_and(|held| held.artifact == item)
}

/// The item that this event switches, and its bearer.
fn switched(event: &EventKind) -> Option<(EntityId, ItemId)> {
    let EventKind::ItemUsed { caster, item, .. } = event else {
        return None;
    };
    let def = dotaoss_core::item_def(*item)?;
    let switch = ((*caster)?, *item);
    matches!(def.effect, UseSpec::Toggle).then_some(switch)
}
