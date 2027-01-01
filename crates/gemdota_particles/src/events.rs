//! What happens to the particles of a system that the systems right below it are told of.

use crate::{
    ops::{OperatorContext, ParticleStep},
    pool::{Departure, ParticlePool},
    scalar::ScalarInput,
};

/// A kind of event (`EventTypeSelection_t`).
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleEvent {
    Spawned,
    Killed,
    Collision,
    FirstCollision,
    KilledOnCollision,
    /// One of four that a system tells of itself.
    User(u8),
}

impl ParticleEvent {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name.strip_prefix("PARTICLE_EVENT_TYPE_MASK_")? {
            "SPAWNED" => Self::Spawned,
            "KILLED" => Self::Killed,
            "COLLISION" => Self::Collision,
            "FIRST_COLLISION" => Self::FirstCollision,
            "KILLED_ON_COLLISION" => Self::KilledOnCollision,
            "USER_1" => Self::User(1),
            "USER_2" => Self::User(2),
            "USER_3" => Self::User(3),
            "USER_4" => Self::User(4),
            _ => return None,
        })
    }
}

/// Tells the systems below when a particle's input passes an edge (`C_OP_SetUserEvent`).
#[derive(serde::Serialize, Clone, Debug)]
pub struct Signal {
    pub input: ScalarInput,
    pub rising: (ScalarInput, Option<ParticleEvent>),
    pub falling: (ScalarInput, Option<ParticleEvent>),
    /// The game only remembers of the first such function of a system that a particle is past the
    /// rising edge. The others tell of it on every step, and never of the falling one.
    pub is_first: bool,
}

impl Signal {
    pub(crate) fn reads(&self) -> crate::CpMask {
        let edges = self.rising.0.reads().union(self.falling.0.reads());
        edges.union(self.input.reads())
    }

    pub(crate) fn apply(
        &self,
        particle: &mut ParticleStep<'_>,
        context: &OperatorContext<'_>,
        ordinal: usize,
    ) {
        let index = particle.index;
        let at = particle.scalar_context(context);
        let mut random =
            crate::math::particle_random(context.seed, particle.pool.draw_key[index], ordinal);
        let mut eval = |input: &ScalarInput| input.eval(&at, &mut random);
        let value = eval(&self.input);
        let edges = [&self.rising.0, &self.falling.0].map(&mut eval);
        let is_past = self.is_first && particle.pool.is_past_edge[index];
        let event = if !is_past && value >= edges[0] {
            particle.pool.is_past_edge[index] |= self.is_first;
            self.rising.1
        } else if is_past && value <= edges[1] {
            particle.pool.is_past_edge[index] = false;
            self.falling.1
        } else {
            None
        };
        if let Some(event) = event {
            particle.pool.tell(event, index);
        }
    }
}

/// The particles that something happened to on the last step, for the kinds of event that some
/// system below waits for.
#[derive(Clone, Debug)]
pub(crate) struct Heard {
    event: ParticleEvent,
    /// Their places, until the end of the step.
    slots: Vec<u32>,
    pub(crate) particles: Vec<Departure>,
}

impl Heard {
    pub(crate) fn new(event: ParticleEvent, most: usize) -> Self {
        Self {
            event,
            slots: Vec::with_capacity(most),
            particles: Vec::with_capacity(most),
        }
    }

    pub(crate) fn copy(&self) -> Self {
        let mut copy = Self::new(self.event, self.slots.capacity());
        copy.slots.extend_from_slice(&self.slots);
        copy.particles.extend_from_slice(&self.particles);
        copy
    }

    pub(crate) fn storage_bytes(&self) -> usize {
        self.slots.capacity() * size_of::<u32>()
            + self.particles.capacity() * size_of::<Departure>()
    }
}

impl ParticlePool {
    pub(crate) fn listen(&mut self, event: ParticleEvent) {
        if !self.heard.iter().any(|heard| heard.event == event) {
            self.heard.push(Heard::new(event, self.capacity()));
        }
    }

    /// The particles an event of the last step was about, in the order it came to them.
    pub(crate) fn told_of(&self, event: ParticleEvent) -> &[Departure] {
        let heard = self.heard.iter().find(|heard| heard.event == event);
        heard.map_or(&[], |heard| &heard.particles)
    }

    /// Nobody hears of more in a step than there is room for particles.
    pub(crate) fn tell(&mut self, event: ParticleEvent, index: usize) {
        for heard in &mut self.heard {
            if heard.event == event && heard.slots.len() < heard.slots.capacity() {
                heard.slots.push(index as u32);
            }
        }
    }

    /// Takes down what the particles are like that something happened to, before the dead go.
    pub(crate) fn settle_events(&mut self) {
        if self.heard.is_empty() {
            return;
        }
        let mut all = std::mem::take(&mut self.heard);
        for heard in &mut all {
            if heard.event == ParticleEvent::Killed {
                // One may be told of its death ahead of it, and by several, and dies only once.
                heard.slots.sort_unstable();
                heard.slots.dedup();
                let told = heard.slots.len();
                for index in (0..self.len()).filter(|&index| self.dead[index]) {
                    let index = index as u32;
                    if heard.slots[..told].binary_search(&index).is_err() {
                        heard.slots.push(index);
                    }
                }
                // They are found by their numbers.
                heard.slots.sort_unstable();
            }
            heard.particles.clear();
            let slots = heard.slots.drain(..).map(|slot| slot as usize);
            let known = slots.filter(|&slot| {
                slot < self.len() && !self.missing_input[slot] && self.pos[slot].is_finite()
            });
            heard
                .particles
                .extend(known.map(|slot| self.parent_sample(slot)));
        }
        self.heard = all;
    }
}
