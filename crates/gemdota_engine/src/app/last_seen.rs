//! Couriers, wards and Roshan as they were seen last. All but the courier have left the match by the
//! end of the tick on which they fall, and its state no longer tells what they were.
use super::{KillParty, KillPartyKind};
use alloc::collections::BTreeMap;
use dotaoss_core::{OBSERVER_WARDS, SENTRY_WARDS, Template};
use dotaoss_proto::{EntityId, Tick, UnitKind, UnitTemplateId, UnitView, WorldView};

/// More than both sides ever have of them at once.
const MOST: usize = 128;

#[derive(Debug, Default)]
pub(super) struct LastSeen(BTreeMap<EntityId, (Tick, KillParty)>);

impl LastSeen {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn party(&self, unit: EntityId) -> Option<&KillParty> {
        self.0.get(&unit).map(|(_, party)| party)
    }

    /// Takes down who is in sight now, and forgets those that have been out of it for the longest.
    pub fn watch(&mut self, view: Option<&WorldView>) {
        let Some(view) = view else { return };
        for unit in &view.units {
            if let Some(party) = party_of(unit) {
                self.0.insert(unit.id, (view.tick, party));
            }
        }
        while self.0.len() > MOST {
            let oldest = self.0.iter().min_by_key(|(_, (seen, _))| *seen);
            let Some((&oldest, _)) = oldest else { return };
            self.0.remove(&oldest);
        }
    }
}

fn party_of(unit: &UnitView) -> Option<KillParty> {
    let kind = match unit.kind {
        UnitKind::Courier => KillPartyKind::Courier(unit.team),
        UnitKind::Roshan => KillPartyKind::Roshan,
        UnitKind::Ward | UnitKind::WardSentry => KillPartyKind::Ward {
            team: unit.team,
            template: unit.template.filter(|&template| sees(template))?,
        },
        _ => return None,
    };
    (!unit.is_illusion).then_some(KillParty {
        seat: unit.owner,
        hero: None,
        kind,
        team: Some(unit.team),
    })
}

/// Whether it is one of the wards that the feed tells of. To the match mines, eggs and the like are
/// wards as well.
fn sees(template: UnitTemplateId) -> bool {
    let key = template.key();
    let mut wards = OBSERVER_WARDS.iter().chain(&SENTRY_WARDS);
    wards.any(|ward| matches!(ward.unit().template, Template::Unit(own) if key == Some(own)))
}
