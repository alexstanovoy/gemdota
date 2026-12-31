//! A VPCF program consumes an authorized effect occurrence and CP samples in game time.
//! The engine owns cue selection, attachment sampling and visibility. Only presentation
//! uses floating point. No system reads a clock, archive or ambient random source.

pub mod binding;
pub mod bridge;
mod children;
pub mod cp;
pub mod emit;
mod events;
pub mod gate;
pub mod geometry;
pub mod gpu;
mod light;
mod math;
pub mod ops;
pub mod pool;
mod relation;
mod render;
pub mod scalar;
mod sim;
mod status;
pub mod vector;

pub use children::RepeatedTrigger;
pub use cp::*;
pub use emit::Emitter;
pub use events::*;
pub use gate::*;
pub use glam::{Quat, Vec3};
pub use light::*;
pub use math::{turn_about, turn_by, turn_toward};
pub use ops::*;
pub use pool::*;
pub use relation::*;
pub use render::*;
pub use scalar::*;
pub use sim::*;
pub use status::StatusLook;
pub use vector::*;
