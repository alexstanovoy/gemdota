//! Standalone edges use public tick and ordinal. Ongoing actions require
//! separate disclosed lifetimes. A release never synthesizes a windup.
use super::{Fact, GameTime, Scope};
use bota_proto::{EntityId, Team};
use gemdota2_anim as anim;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occurrence {
    scope: Scope,
    id: u64,
}

impl Fact<'_> {
    pub fn occurrence(&self) -> Occurrence {
        Occurrence {
            scope: self.scope,
            id: (u64::from(self.tick.index()) << 32) | u64::from(self.ordinal),
        }
    }
}

impl Occurrence {
    pub fn id(self) -> u64 {
        self.id
    }
    pub fn animation(self, subject: EntityId, role: u32, path: u64, ordinal: u32) -> anim::DrawKey {
        let viewer = match self.scope.viewer {
            Team::Radiant => 0,
            Team::Dire => 1,
            Team::Neutral => 2,
            Team::Demo => 3,
        };
        anim::DrawKey {
            match_id: anim::MatchId(self.scope.match_id),
            perspective: anim::Perspective(viewer),
            instance: anim::InstanceId(
                (u64::from(subject.generation) << 32) | u64::from(subject.idx),
            ),
            occurrence: anim::OccurrenceId(self.id),
            role,
            path,
            ordinal,
        }
    }
}

impl GameTime {
    pub fn animation(self) -> anim::GameTime {
        anim::GameTime(self.micros())
    }
}

use super::WorldError;
use gemdota2_gpu_types::effects as particles;

impl GameTime {
    pub fn particles(self) -> particles::GameTime {
        particles::GameTime::from_micros(self.micros())
    }
}

/// Allocated only for a disclosed root with known event time. Its children
/// are owned by the authored program. Pool identity never influences draws.
#[derive(Default)]
pub struct EffectStream {
    next: u64,
}

impl EffectStream {
    pub fn start(
        &mut self,
        fact: &Fact<'_>,
        subject: EntityId,
        role: u32,
        held: bool,
    ) -> Result<Option<particles::Start>, WorldError> {
        let Some(at) = fact.at else { return Ok(None) };
        self.next = self.next.checked_add(1).ok_or(WorldError::Limit)?;
        let id = particles::EffectId::new(self.next).ok_or(WorldError::Limit)?;
        let variation = fact
            .occurrence()
            .animation(subject, role, 0, 0)
            .draw(anim::Purpose(2));
        Ok(Some(particles::Start {
            at: at.particles(),
            id,
            variation,
            held,
        }))
    }
}

/// Ability and item registries have separate identities. A cast without
/// an ability field never aliases another slot or a preceding cast.
pub fn ability_key(id: bota_proto::AbilityId) -> anim::AbilityKey {
    anim::AbilityKey(u32::from(id.0))
}

impl super::UnitSample<'_> {
    pub fn cast_binding<'a>(
        &self,
        bindings: &'a anim::CastBindings<'_>,
    ) -> Option<&'a anim::BoundAbility> {
        bindings.get(ability_key(self.unit.cast?.ability?))
    }
    pub fn channel_binding<'a>(
        &self,
        bindings: &'a anim::CastBindings<'_>,
    ) -> Option<&'a anim::BoundAbility> {
        bindings.get(ability_key(self.unit.channel?.ability))
    }
}
