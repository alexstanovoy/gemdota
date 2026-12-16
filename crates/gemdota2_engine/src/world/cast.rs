//! An observed cast point and a committed cast are independent disclosures.
//! The current pin supplies neither a common lifetime nor an effective gain.
use super::{Fact, TickContext, WorldFrame};
use dotaoss_proto::{AbilityId, EntityId, EventKind, UnitActionPhase, Vec2};
use gemdota2_anim::Age;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Windup {
    pub ability: AbilityId,
    pub age: Age,
    pub remaining_ticks: u32,
}

impl WorldFrame<'_> {
    /// Exact observed age at the discrete cut. Do not extend the cast into
    /// the next sample or backdate an occurrence from a remaining duration.
    pub fn windup(&self, id: EntityId) -> Option<Windup> {
        let unit = self.unit(id)?.observation();
        let phase = unit.action_phase?;
        if phase.phase != UnitActionPhase::CastPoint {
            return None;
        }
        let cast = unit.cast?;
        let beats_per_second =
            u64::from(dotaoss_core::BEATS_PER_TICK) * u64::from(self.rate.per_second());
        let micros = u64::from(phase.elapsed.count()) * 1_000_000 / beats_per_second;
        Some(Windup {
            ability: cast.ability?,
            age: Age::from_micros(micros)?,
            remaining_ticks: cast.goes_off_in.count(),
        })
    }
}

/// Single projected edge. Its ordinal counts *all* facts on this tick.
/// Actor, point and target remain separate when inspected by a listener.
pub struct CastCommit<'a> {
    fact: Fact<'a>,
    caster: EntityId,
    ability: AbilityId,
    target: Option<EntityId>,
    point: Option<Vec2>,
    level: Option<u8>,
}

impl<'a> CastCommit<'a> {
    pub fn caster(&self) -> EntityId {
        self.caster
    }
    pub fn ability(&self) -> AbilityId {
        self.ability
    }
    pub fn target(&self) -> Option<EntityId> {
        self.target
    }
    pub fn point(&self) -> Option<Vec2> {
        self.point
    }
    pub fn level(&self) -> Option<u8> {
        self.level
    }
    pub fn fact(&self) -> &Fact<'a> {
        &self.fact
    }
}

impl<'a> TickContext<'a> {
    pub fn casts(&self) -> impl Iterator<Item = CastCommit<'a>> + '_ {
        self.facts().filter_map(|fact| {
            let EventKind::AbilityCast {
                caster,
                ability,
                target,
                point,
                level,
                ..
            } = fact.event()
            else {
                return None;
            };
            Some(CastCommit {
                fact,
                caster: *caster,
                ability: *ability,
                target: target.as_deref().copied(),
                point: *point,
                level: *level,
            })
        })
    }
}
