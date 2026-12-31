//! Functions of a system that start its children, or end it with them.

use crate::{
    cp::CpMask,
    math::SplitMix64,
    ops::PreState,
    scalar::{ScalarContext, ScalarInput},
};

/// Starts the children of a group over and over, one of those that are over at a time
/// (`C_OP_RepeatedTriggerChildGroup`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct RepeatedTrigger {
    pub group: i32,
    /// Seconds from one to the next.
    pub refire: ScalarInput,
    /// How many follow the first before the cooldown.
    pub cluster: ScalarInput,
    /// Seconds more between two clusters.
    pub cooldown: ScalarInput,
    /// Only as many of the group as the system has particles take part.
    pub is_limited: bool,
}

impl RepeatedTrigger {
    pub(crate) fn reads(&self) -> CpMask {
        let times = self.refire.reads().union(self.cooldown.reads());
        times.union(self.cluster.reads())
    }

    /// Which of the children `asleep` starts now.
    pub(crate) fn fire(
        &self,
        state: &mut PreState,
        asleep: &[usize],
        at: &ScalarContext<'_>,
        random: &mut SplitMix64,
    ) -> Option<usize> {
        let follow = |random: &mut SplitMix64| self.cluster.eval(at, random) as i32;
        let cluster = match state.cluster {
            Some(cluster) => cluster,
            None => *state.cluster.insert(follow(random)),
        };
        if at.system_age < state.due {
            return None;
        }
        let draw = random.unit() * asleep.len() as f32;
        let child = asleep.get(draw as usize).copied();
        state.started += i32::from(child.is_some());
        state.due = at.system_age + self.refire.eval(at, random);
        if state.started > cluster {
            state.started = 0;
            state.due += self.cooldown.eval(at, random);
            state.cluster = Some(follow(random));
        }
        child
    }
}
