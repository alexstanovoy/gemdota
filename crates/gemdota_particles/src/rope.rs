//! What holds the particles of a rope together, one after another.

use crate::{
    cp::CpMask,
    math::particle_random,
    ops::OperatorContext,
    pool::ParticlePool,
    scalar::{ScalarContext, ScalarInput},
};

/// Draws each particle and the next to within two distances of one another
/// (`C_OP_RopeSpringConstraint`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct Spring {
    /// The length of one link at rest, as a share of that at the start.
    pub rest: ScalarInput,
    /// The least and the greatest length of a link, as shares of that at rest.
    pub bounds: [ScalarInput; 2],
    /// How much of what is missing it makes good for each second of a step.
    pub speed: f32,
    /// The length of a link at the start. Below 0 it is what the particles were born with.
    pub length: ScalarInput,
}

impl Spring {
    /// The game leaves a rope alone in a longer step.
    const LONGEST_STEP: f32 = 0.1;

    pub(crate) fn reads(&self) -> CpMask {
        let [low, high] = self.bounds.each_ref().map(ScalarInput::reads);
        let bounds = low.union(high).union(self.length.reads());
        self.rest.reads().union(bounds)
    }

    /// `start` is the length of a link at the start, once it is known.
    pub(crate) fn solve(
        &self,
        pool: &mut ParticlePool,
        context: &OperatorContext<'_>,
        ordinal: usize,
        start: &mut Option<f32>,
    ) {
        let ended = context.end_cap_age.unwrap_or_default();
        let at = ScalarContext::of_system(context.points, context.system_age, ended);
        let mut random = particle_random(context.seed, 0, ordinal);
        let mut eval = |input: &ScalarInput| input.eval(&at, &mut random);
        let length = eval(&self.length);
        if length >= 0.0 {
            *start = Some(length);
        } else if start.is_none() && !pool.is_empty() {
            let links = pool.start_pos.windows(2);
            let whole: f32 = links.map(|link| link[0].distance(link[1])).sum();
            *start = Some(whole / pool.len() as f32);
        }
        let Some(length) = start.filter(|_| context.step <= Self::LONGEST_STEP) else {
            return;
        };
        let rest = eval(&self.rest) * length;
        let [low, high] = self.bounds.each_ref().map(|bound| eval(bound) * rest);
        let share = context.step * self.speed;
        for index in 1..pool.len() {
            let way = pool.pos[index] - pool.pos[index - 1];
            let distance = way.length();
            let wanted = if distance > high {
                high
            } else if distance < low {
                low
            } else {
                continue;
            };
            let missing = way / distance.max(f32::EPSILON) * (wanted - distance) * share;
            pool.pos[index] += missing * 0.5;
            pool.pos[index - 1] -= missing * 0.5;
        }
    }
}
