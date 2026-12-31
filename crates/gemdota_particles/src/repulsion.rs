//! Pushes that keep particles off what is around a point.

use glam::Vec3;

use crate::{
    cp::{ControlPoints, CpIndex, CpMask},
    geometry::Trace,
    math::lerp_vec,
    ops::DRAWN_FRAMES,
    pool::Particle,
};

/// Moves particles away from what stands near a point (`C_INIT_InitialRepulsionVelocity`).
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct Repulsion {
    pub cp: CpIndex,
    /// The push where nothing is near, and where all is.
    pub bounds: [Vec3; 2],
    /// How far it looks.
    pub reach: f32,
    /// It goes by the size of the particle.
    pub is_proportional: bool,
    /// It takes the push from the point and the next one, where a system above left it.
    pub is_inherited: bool,
    /// The children it leaves the push to, and at which point.
    pub children: Option<(i32, CpIndex)>,
}

impl Repulsion {
    pub(crate) fn reads(&self) -> CpMask {
        let own = CpMask::of(self.cp);
        match self.cp.next() {
            Some(next) if self.is_inherited => own.with(next),
            _ => own,
        }
    }

    /// Which way the push goes, and how much of it there is.
    pub(crate) fn push(&self, points: &ControlPoints) -> (Vec3, f32) {
        let origin = points[self.cp].pos;
        if self.is_inherited {
            let strength = self.cp.next().map_or(0.0, |cp| points[cp].pos.x);
            return (origin, strength);
        }
        let axes = [Vec3::X, Vec3::Y, Vec3::Z];
        let mut push = Vec3::ZERO;
        let mut strength = 0.0;
        for axis in axes.into_iter().flat_map(|axis| [axis, -axis]) {
            let end = origin + axis * self.reach;
            let trace = points.terrain().map(|terrain| terrain.trace(origin, end));
            let Some(Trace::Hit { position, .. }) = trace else {
                continue;
            };
            let near = 1.0 - (origin.distance(position) / self.reach).clamp(0.0, 1.0);
            push -= axis * near;
            strength += near;
        }
        (push.normalize_or_zero(), strength)
    }

    /// The game moves the particle on from where it was, so it goes on at that step each frame.
    pub(crate) fn apply(&self, particle: &mut Particle, points: &ControlPoints) {
        let (way, strength) = self.push(points);
        let [low, high] = self.bounds;
        let size = if self.is_proportional {
            particle.radius
        } else {
            1.0
        };
        let step = lerp_vec(low, high, strength) * way * size;
        particle.pos += step;
        particle.vel += step * DRAWN_FRAMES;
    }
}
