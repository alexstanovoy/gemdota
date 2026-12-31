//! Animation decisions and Source-space pose sampling at signed game times.
//!
//! Compile each installed model with [`SequenceGraph::read`]. Its identifiers are
//! local to that graph. Resolve animation references and modifiers at asset load,
//! then supply disclosed occurrences to [`Animator`] in presentation order.
//!
//! [`Animator::state`] and [`PoseSampler::sample`] do not advance playback. Dispatch
//! [`Animator::next_marker`] deadlines separately. Keep [`ClothSim`] on a visual
//! copy of the matrices if the analytic pose is also needed for picking.

mod action;
mod activity;
mod anchor;
mod animator;
mod bindings;
mod blend;
mod clip;
mod cloth;
mod draw;
mod error;
pub mod face;
pub mod gpu;
mod graph;
mod motion;
mod sample;
mod skeleton;
#[cfg(test)]
#[path = "../../gemdota_testkit/src/synthetic_vmdl.rs"]
pub(crate) mod synthetic_vmdl;
mod time;

pub use action::*;
pub use activity::*;
pub use anchor::*;
pub use animator::*;
pub use bindings::*;
pub use blend::*;
pub use clip::*;
pub use cloth::*;
pub use draw::*;
pub use error::DecodeError;
pub use graph::*;
pub use motion::*;
pub use sample::*;
pub use skeleton::*;
pub use time::*;
