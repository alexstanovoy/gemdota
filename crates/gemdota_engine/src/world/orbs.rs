//! The orbs around a hero that conjures them. The view tells of an effect for each kind that he
//! knows, and not of how many he has. Each cast of one is told, and three stay.
use alloc::collections::BTreeMap;
use dotaoss_core::heroes::invoker::ORBS;
use dotaoss_proto::{AbilityId, EntityId, EventKind, WorldView};

const AROUND: usize = 3;
/// More heroes than a match can have with orbs.
const MAX_BEARERS: usize = 32;

/// Those of one hero, oldest first.
#[derive(Clone, Copy, Debug)]
struct Ring {
    orbs: [AbilityId; AROUND],
    count: usize,
}

impl Ring {
    fn put(&mut self, orb: AbilityId) {
        if self.count == AROUND {
            self.orbs.rotate_left(1);
            self.count -= 1;
        }
        self.orbs[self.count] = orb;
        self.count += 1;
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Orbs(BTreeMap<EntityId, Ring>);

impl Orbs {
    pub fn is_orb(ability: AbilityId) -> bool {
        ORBS.contains(&ability)
    }

    /// Those that `bearer` was seen to conjure and still has, oldest first.
    pub fn around(&self, bearer: EntityId) -> &[AbilityId] {
        let ring = self.0.get(&bearer);
        ring.map_or(&[], |ring| &ring.orbs[..ring.count])
    }

    /// Whether `events` or what is in sight changes anything, which is rarely so.
    pub fn is_changed_by(&self, view: &WorldView, events: &[EventKind]) -> bool {
        events.iter().any(|event| conjured(event).is_some())
            || self.0.keys().any(|&id| !is_followed(view, id))
    }

    pub fn record(&mut self, view: &WorldView, events: &[EventKind]) {
        self.0.retain(|&id, _| is_followed(view, id));
        for (bearer, orb) in events.iter().filter_map(conjured) {
            let is_known = self.0.contains_key(&bearer);
            if !is_followed(view, bearer) || !is_known && self.0.len() >= MAX_BEARERS {
                continue;
            }
            let ring = self.0.entry(bearer).or_insert(Ring {
                orbs: [orb; AROUND],
                count: 0,
            });
            ring.put(orb);
        }
    }
}

fn conjured(event: &EventKind) -> Option<(EntityId, AbilityId)> {
    match event {
        EventKind::AbilityCast {
            caster, ability, ..
        } if Orbs::is_orb(*ability) => Some((*caster, *ability)),
        _ => None,
    }
}

/// Whether every cast of a bearer is told, and it still has an ability to cast. An enemy may conjure
/// others while it is out of sight. A dead hero of the own side has its orbs when it is back, and
/// until then the view has it as the unit of its player. Anything else has left the world.
fn is_followed(view: &WorldView, id: EntityId) -> bool {
    match view.unit(id) {
        Some(unit) => unit.abilities.iter().any(|slot| Orbs::is_orb(slot.id)),
        None => view.players.iter().any(|player| {
            view.viewer.is_none_or(|team| player.team == team) && player.unit == Some(id)
        }),
    }
}
