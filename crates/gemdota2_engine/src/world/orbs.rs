//! The orbs around a hero that conjures them. The view tells of an effect for each kind that he
//! knows, and not of how many he has. Each cast of one is told, and three stay.
use alloc::collections::BTreeMap;
use dotaoss_core::heroes::invoker::ORBS;
use dotaoss_proto::{AbilityId, EntityId, EventKind, Team, WorldView};

const AROUND: usize = 3;
/// More heroes than a match can have with orbs.
const MAX_BEARERS: usize = 32;

/// Those of one hero, oldest first.
#[derive(Clone, Copy, Debug)]
struct Ring {
    side: Team,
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
            || self
                .0
                .iter()
                .any(|(&id, ring)| !is_followed(view, id, ring))
    }

    pub fn record(&mut self, view: &WorldView, events: &[EventKind]) {
        for (bearer, orb) in events.iter().filter_map(conjured) {
            let Some(side) = view.unit(bearer).map(|unit| unit.team) else {
                continue;
            };
            if self.0.len() >= MAX_BEARERS && !self.0.contains_key(&bearer) {
                continue;
            }
            let ring = self.0.entry(bearer).or_insert(Ring {
                side,
                orbs: [orb; AROUND],
                count: 0,
            });
            ring.put(orb);
        }
        self.0.retain(|&id, ring| is_followed(view, id, ring));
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

/// Whether every cast of a hero is told. One of the enemy may conjure others out of sight.
fn is_followed(view: &WorldView, id: EntityId, ring: &Ring) -> bool {
    view.unit(id).is_some() || view.viewer.is_none_or(|viewer| viewer == ring.side)
}
