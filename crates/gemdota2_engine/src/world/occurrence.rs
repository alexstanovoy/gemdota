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
