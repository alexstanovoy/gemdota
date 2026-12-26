//! Particles that shine only where control points light them (`C_OP_ControlpointLight`), as the
//! wave of a blow does on whom it strikes.

use glam::Vec3;

use crate::{
    cp::CpIndex,
    ops::{OperatorContext, ParticleStep},
};

/// A light on a control point.
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct PointLight {
    pub cp: CpIndex,
    pub offset: Vec3,
    pub color: Vec3,
    pub falloff: Falloff,
}

/// Up to four of them, whose light a particle takes for its colour.
#[derive(serde::Serialize, Clone, Debug)]
pub struct PointLights {
    pub lights: Vec<PointLight>,
    /// How much of its own colour a particle keeps besides.
    pub kept: f32,
    /// It gets no darker than it was, or no brighter.
    pub no_darker: bool,
    pub no_brighter: bool,
    /// A light reaches only the side that is turned to it, which looks away from its point.
    pub is_sided: bool,
    /// Valve Half-Lambert wrap `(0.5 * dot + 0.5)^2` when `is_sided` is true (`m_bUseHLambert`).
    pub half_lambert: bool,
}

/// One over a polynomial of the distance.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Falloff([f32; 3]);

impl Falloff {
    /// Half as strong as a light is `half` away, and next to nothing at `none`. The game bends the
    /// curve until it falls all the way, which leaves it brighter near the light.
    #[must_use]
    pub fn between(half: f32, none: f32) -> Option<Self> {
        /// One over what is left of the light `none` away.
        const NOTHING: f32 = 256.0;
        const STEPS: u8 = 20;
        let none = if none < half { half * 2.0 } else { none };
        if half <= 0.0 || none <= half {
            return None;
        }
        let straight = 1.0 + (NOTHING - 1.0) * half / none;
        let through = |middle: f32| {
            let square = ((NOTHING - 1.0) / none - (middle - 1.0) / half) / (none - half);
            [1.0, (middle - 1.0) / half - square * half, square]
        };
        let bent = (0..=STEPS).map(|step| {
            let share = f32::from(step) / f32::from(STEPS);
            through(2.0 + (straight - 2.0) * share)
        });
        let mut bent = bent.skip_while(|[_, slope, square]| 2.0 * square + slope < 0.0);
        let curve = bent.next().unwrap_or_else(|| through(straight));
        let scale = 2.0 / Self(curve).inverse(half);
        Some(Self(curve.map(|part| part * scale)))
    }

    fn inverse(self, distance: f32) -> f32 {
        let Self([constant, slope, square]) = self;
        constant + distance * (slope + distance * square)
    }

    #[must_use]
    pub fn at(self, distance: f32) -> f32 {
        1.0 / self.inverse(distance)
    }
}

impl PointLights {
    pub(crate) fn apply(&self, particle: &mut ParticleStep<'_>, context: &OperatorContext<'_>) {
        let index = particle.index;
        let place = particle.pool.pos[index];
        let own = particle.pool.color_rgb[index];
        let lit = self.lights.iter().map(|light| {
            let point = context.points[light.cp].pos;
            let way = point + light.offset - place;
            let turned = if self.is_sided {
                let normal = (place - point).normalize_or_zero();
                let dot = way.normalize_or_zero().dot(normal);
                if self.half_lambert {
                    let wrapped = dot * 0.5 + 0.5;
                    wrapped * wrapped
                } else {
                    dot.max(0.0)
                }
            } else {
                1.0
            };
            light.color * light.falloff.at(way.length()) * turned
        });
        let color = own * self.kept + lit.sum::<Vec3>();
        let least = if self.no_darker { own } else { Vec3::ZERO };
        let most = if self.no_brighter { own } else { Vec3::ONE };
        particle.pool.color_rgb[index] = color.max(least).min(most);
    }
}

#[cfg(test)]
mod tests {
    use super::Falloff;

    /// By the function of build 7029, whose curve through these two distances would dip first.
    #[test]
    fn a_light_whose_curve_would_dip_is_bent_until_it_only_falls() {
        let light = Falloff::between(64.0, 100.0).expect("two distances");
        assert!((light.at(64.0) - 0.5).abs() < 1e-3);
        assert!(light.at(0.0) > 50.0, "{}", light.at(0.0));
        let steps = (0..40_u8).map(|step| light.at(f32::from(step) * 10.0));
        let steps: Vec<_> = steps.collect();
        assert!(steps.is_sorted_by(|near, far| near > far), "{steps:?}");
    }

    #[test]
    fn a_light_that_falls_slowly_is_whole_at_its_point_and_half_as_strong_half_way() {
        let light = Falloff::between(10.0, 1000.0).expect("two distances");
        assert!((light.at(0.0) - 1.0).abs() < 1e-3, "{}", light.at(0.0));
        assert!((light.at(10.0) - 0.5).abs() < 1e-3);
        assert!((light.at(1000.0) - 1.0 / 256.0).abs() < 1e-4);
    }
}
