//! Standalone edges use public tick and ordinal. Ongoing actions require
//! separate disclosed lifetimes. A release never synthesizes a windup.
use super::{Fact, GameTime, Scope, WorldError, WorldFrame};
use alloc::vec::Vec;
use dotaoss_proto::{EntityId, Team};
use gemdota2_anim as anim;
use gemdota2_gpu_types::{Transform, effects as particles};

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
            Some(Team::Radiant) => 0,
            Some(Team::Dire) => 1,
            Some(Team::Neutral) => 2,
            Some(Team::Demo) => 3,
            None => 4,
        };
        anim::DrawKey {
            match_id: anim::MatchId(self.scope.match_id),
            perspective: anim::Perspective(viewer),
            instance: anim::InstanceId(
                (u64::from(subject.generation()) << 32) | u64::from(subject.index()),
            ),
            occurrence: anim::OccurrenceId(self.id),
            role,
            path,
            ordinal,
        }
    }
}

/// One active root particle lifetime tracked by the engine independently of GPU pools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveEffect {
    pub id: particles::EffectId,
    pub occurrence: Occurrence,
    pub subject: EntityId,
    pub role: u32,
    pub start: GameTime,
    pub end: Option<GameTime>,
}

/// Allocated only for a disclosed root with known event time. Its children
/// are owned by the authored program. Pool identity never influences draws.
#[derive(Default)]
pub struct EffectStream {
    next: u64,
    active: Vec<ActiveEffect>,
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
            at,
            id,
            variation,
            held,
        }))
    }

    /// Start and retain a root effect lifetime so overlapping casts keep distinct
    /// identities, variations, and expiry bounds without clobbering one another.
    pub fn begin(
        &mut self,
        fact: &Fact<'_>,
        subject: EntityId,
        role: u32,
        duration_micros: Option<i64>,
        held: bool,
    ) -> Result<Option<particles::Start>, WorldError> {
        let Some(start) = self.start(fact, subject, role, held)? else {
            return Ok(None);
        };
        let at = fact.at.expect("start succeeded with event game time");
        let end = duration_micros.map(|d| GameTime(at.micros().saturating_add(d)));
        self.active.push(ActiveEffect {
            id: start.id,
            occurrence: fact.occurrence(),
            subject,
            role,
            start: at,
            end,
        });
        Ok(Some(start))
    }

    /// Retire effects whose declared lifetime has ended at or before `now`,
    /// preserving all overlapping effects that remain live.
    pub fn retire_before(&mut self, now: GameTime) -> Vec<particles::EffectId> {
        let mut retired = Vec::new();
        self.active.retain(|entry| {
            if entry.end.is_some_and(|end| now.micros() >= end.micros()) {
                retired.push(entry.id);
                false
            } else {
                true
            }
        });
        retired
    }

    pub fn active(&self) -> &[ActiveEffect] {
        &self.active
    }

    /// Retire specific active effects (e.g., when GPU evaluation finishes or capacity evicts).
    pub fn retire(&mut self, ids: &[particles::EffectId]) {
        if ids.is_empty() {
            return;
        }
        self.active.retain(|entry| !ids.contains(&entry.id));
    }

    pub fn clear(&mut self) {
        self.active.clear();
    }

    /// Resolve a control point transform ONLY when `source` is currently authorized
    /// and visible in `frame`. A concealed or fogged source never supplies a position.
    #[must_use]
    pub fn authorized_origin(frame: &WorldFrame<'_>, source: EntityId) -> Option<Transform> {
        Some(frame.unit(source)?.transform())
    }
}

/// Ability and item registries have separate identities. A cast without
/// an ability field never aliases another slot or a preceding cast.
pub fn ability_key(id: dotaoss_proto::AbilityId) -> anim::AbilityKey {
    anim::AbilityKey(u32::from(id.0))
}

impl super::UnitSample<'_> {
    pub fn cast_binding<'a>(
        &self,
        bindings: &'a anim::CastBindings<'_>,
    ) -> Option<&'a anim::BoundAbility> {
        let act = self
            .unit
            .action
            .filter(|a| a.phase == dotaoss_proto::ActionPhase::CastPoint)?;
        let Some(dotaoss_proto::Inflictor::Ability(ability)) = act.inflictor else {
            return None;
        };
        bindings.get(ability_key(ability))
    }
    pub fn channel_binding<'a>(
        &self,
        bindings: &'a anim::CastBindings<'_>,
    ) -> Option<&'a anim::BoundAbility> {
        let act = self
            .unit
            .action
            .filter(|a| a.phase == dotaoss_proto::ActionPhase::Channel)?;
        let Some(dotaoss_proto::Inflictor::Ability(ability)) = act.inflictor else {
            return None;
        };
        bindings.get(ability_key(ability))
    }
}
