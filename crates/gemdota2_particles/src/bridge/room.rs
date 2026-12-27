//! How many particles of a system there can be at once, where what it does tells. Many systems
//! allow far more than they ever have, and a place for each would be kept free on the GPU.

use super::{EndCapPhase, Stage, SystemDefinition, Update};
use crate::{
    Emitter, Initializer, Operator,
    emit::Mode,
    gate::Gate,
    ops::{ParticleField, ScalarField},
    render::Pick,
    scalar::{ScalarInput, ScalarMapping, ScalarSource, SetMethod},
};

/// Births and deaths of one step may each be counted a step late.
const LATE_STEPS: f32 = 2.0;

/// None where it cannot be told. `restarts` tells that something may have the emitters begin anew
/// while what they brought forth before still lives.
pub(super) fn most_alive(system: &SystemDefinition, restarts: bool) -> Option<usize> {
    let step = system.max_step_us as f32 / 1_000_000.0;
    let life = longest_life(system).map(|life| life + LATE_STEPS * step);
    let births = system
        .emitters
        .iter()
        .map(|stage| births(stage, life, restarts));
    births
        .sum::<Option<usize>>()?
        .checked_add(system.initial_particles)
}

/// How many of the particles an emitter brings forth live at once, when each lives for `life`
/// seconds at most.
fn births(stage: &Stage<Emitter>, life: Option<f32>, restarts: bool) -> Option<usize> {
    let emitter = &stage.function;
    let scaled = emitter.per_parent != 0.0
        || stage.gate.strength_cp.is_some()
        || stage.gate.strength_age.is_some();
    match &emitter.mode {
        Mode::Burst { count, .. } if !restarts => whole(greatest(count)?),
        Mode::Continuous(rate) if !scaled => {
            let duration = greatest(&emitter.duration)?;
            let ends = duration > 0.0 && emitter.duration.is_constant() && !restarts;
            let lasts = [life, ends.then_some(duration)].into_iter().flatten();
            whole((greatest(rate)? * lasts.reduce(f32::min)?).max(0.0) + 1.0)
        }
        Mode::Maintain { count, scale, .. } => whole(count.constant()? * scale.constant()?),
        _ => None,
    }
}

/// The number a system could be asked to have room for, rounded up.
fn whole(count: f32) -> Option<usize> {
    let is_a_count = count.is_finite() && count < u32::MAX as f32;
    is_a_count.then(|| count.max(0.0).ceil() as usize)
}

/// None if some of its particles may outlive every number of seconds.
fn longest_life(system: &SystemDefinition) -> Option<f32> {
    const LIFE: Pick = Pick::Scalar(ScalarField::Lifetime);
    let mut operators = system.operators.iter();
    let ends = operators.clone().any(|stage| {
        let decays =
            matches!(&stage.function, Update::Particle(op) if matches!(**op, Operator::Decay));
        decays && is_always_on(stage)
    });
    let changes = operators.any(|stage| match &stage.function {
        Update::Particle(op) => op.gives(LIFE) || takes_the_age_of_another(op),
        _ => false,
    });
    if !ends || changes {
        return None;
    }
    let givers = system.initializers.iter().map(|stage| &stage.function);
    let mut lives = givers
        .filter(|init| init.gives(LIFE))
        .map(|init| match init {
            Initializer::Set {
                method: SetMethod::Replace,
                input,
                ..
            } => greatest(input),
            _ => None,
        });
    // One that does not run, or only in part, leaves what was there.
    lives.try_fold(system.defaults.lifetime, |most, life| Some(most.max(life?)))
}

fn takes_the_age_of_another(op: &Operator) -> bool {
    let Operator::InheritFromParentParticlesV2 { field, .. } = op else {
        return false;
    };
    matches!(field, ParticleField::CreationTime)
}

fn is_always_on(stage: &Stage<Update>) -> bool {
    stage.gate == Gate::default() && stage.phase == EndCapPhase::Always && !stage.once
}

/// The greatest value an input can have, if a few numbers tell.
fn greatest(input: &ScalarInput) -> Option<f32> {
    let ends = match input.source {
        ScalarSource::Literal(value) => [value; 2],
        ScalarSource::Random {
            range,
            sign_flip: false,
            ..
        } if keeps_order(&input.mapping) => range,
        _ => return None,
    };
    let [first, second] = ends.map(|end| input.mapping.map(end));
    (first.is_finite() && second.is_finite()).then(|| first.max(second))
}

/// Whether what lies between two numbers is mapped between what they are mapped to.
fn keeps_order(mapping: &ScalarMapping) -> bool {
    match mapping {
        ScalarMapping::Direct
        | ScalarMapping::Mult(_)
        | ScalarMapping::Min(_)
        | ScalarMapping::Max(_)
        | ScalarMapping::Round(_) => true,
        ScalarMapping::Remap { looped, bias, .. } => !looped && bias.is_none(),
        ScalarMapping::Radians(of) => keeps_order(of),
        ScalarMapping::Curve(_) | ScalarMapping::Mod(_) | ScalarMapping::Notched { .. } => false,
    }
}
