//! When a function runs over the age of its system, and how strongly: the windows and ramps its
//! timing gives it.
//!
//! A function's timing may start it late (a fade-in), end it (a fade-out) or hold it to a stretch
//! of the age (a strength that is 1 inside a range and 0 outside it). A fade whose start and end
//! are one age is a step; one whose ends differ ramps the function's strength linearly between
//! them. A function that does not scale what it does by its strength runs only at full strength,
//! so it has no ramped gate: the bridge leaves such a function out rather than guess.
//!
//! A function also waits for the control points it reads to hold a value: a point nothing has
//! set holds only the zero that fills it, and a function fed that zero would draw a wrong
//! picture rather than none. It does not wait where the caller tells that all points are set.
//! The point that gives a function its strength is no such input. Unset, its zero turns the
//! function off: that is how the game leaves out what an effect only does on request, such as
//! the recolour of a gem.

use crate::{
    cp::{ControlPoints, CpIndex, CpMask},
    scalar::ScalarMapping,
};
use std::sync::Arc;

/// A control-point component that scales a function's gate strength (`m_flOpStrength`).
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct CpStrength {
    pub cp: CpIndex,
    pub component: u8,
    pub input: [f32; 2],
    pub output: [f32; 2],
    /// The second output within the input's range and the first outside it, with nothing between.
    pub notched: bool,
}

impl CpStrength {
    #[must_use]
    pub fn eval(self, points: &ControlPoints) -> f32 {
        let value = points[self.cp]
            .pos
            .to_array()
            .get(usize::from(self.component))
            .copied()
            .unwrap_or(0.0);
        let [from, to] = self.input;
        let along = if self.notched {
            f32::from((from..=to).contains(&value))
        } else if to == from {
            1.0
        } else {
            ((value - from) / (to - from)).clamp(0.0, 1.0)
        };
        let [low, high] = self.output;
        (low + (high - low) * along).clamp(0.0, 1.0)
    }

    /// Whether it only ever is nothing or full.
    fn is_step(self) -> bool {
        self.notched && self.output.iter().all(|end| *end <= 0.0 || *end >= 1.0)
    }
}

/// The ages of a system at which one of its functions runs, and how strongly. The default runs at
/// every age at full strength.
#[derive(serde::Serialize, Clone, Debug, Default, PartialEq)]
pub struct Gate {
    /// Strength rises from nothing at the first age to full at the second. Before the first age it
    /// is nothing.
    pub fade_in: [f32; 2],
    /// Strength falls from full at the first age to nothing at the second. After the second age it
    /// is nothing, if that age is above zero.
    pub fade_out: [f32; 2],
    /// Runs only within this range of ages.
    pub within: Option<[f32; 2]>,
    /// Optional control-point multiplier on the gate strength (`m_flOpStrength`).
    pub strength_cp: Option<CpStrength>,
    /// Optional collection-age mapping on the gate strength (`m_flOpStrength`).
    pub strength_age: Option<Arc<ScalarMapping>>,
    /// Runs only once these control points hold a value.
    pub needs: CpMask,
    /// Authored period of the fade envelope. Zero means no repetition.
    pub period: f32,
}

impl Gate {
    /// Whether the control points it needs hold a value.
    #[must_use]
    pub fn is_fed(&self, points: &ControlPoints) -> bool {
        points.hold(self.needs)
    }

    /// Whether the strength only ever is nothing or full.
    #[must_use]
    pub fn is_step(&self) -> bool {
        self.fade_in[0] == self.fade_in[1]
            && self.fade_out[0] == self.fade_out[1]
            && self.strength_cp.is_none_or(CpStrength::is_step)
            && self.strength_age.is_none()
    }

    /// The strength at `age`, from nothing to full, as its fades and window give it.
    #[must_use]
    pub fn strength(&self, age: f32) -> f32 {
        let raw_age = age;
        let age = if self.period > 0.0 {
            (age / self.period).rem_euclid(1.)
        } else {
            age
        };
        let [in_start, in_end] = self.fade_in;
        let [out_start, out_end] = self.fade_out;
        if in_start > age || (out_end > 0.0 && out_end < age) {
            return 0.0;
        }
        if self
            .within
            .is_some_and(|[start, end]| !(start..=end).contains(&age))
        {
            return 0.0;
        }
        let in_end = in_end.max(in_start);
        let out_start = out_start.max(in_end);
        let out_end = out_end.max(out_start);
        let mut strength: f32 = 1.0;
        if in_end > age && in_end > in_start {
            strength = strength.min((age - in_start) / (in_end - in_start));
        }
        if age > out_start && out_end > out_start {
            strength = strength.min((age - out_end) / (out_start - out_end));
        }
        if let Some(age_strength) = &self.strength_age {
            strength *= age_strength.map(raw_age).clamp(0.0, 1.0);
        }
        strength
    }

    /// Whether it runs at every age at full strength.
    #[must_use]
    pub fn is_unbounded(&self) -> bool {
        self.fade_in == [0.0; 2]
            && self.fade_out == [0.0; 2]
            && self.within.is_none()
            && self.strength_age.is_none()
    }

    /// Exact area of the piecewise linear gate. Repeated periods take constant time.
    pub(crate) fn area(&self, age: f64) -> f64 {
        let time = age.max(0.);
        if self.is_unbounded() {
            return time;
        }
        let period = f64::from(self.period);
        if period > 0.0 {
            return period
                * ((time / period).floor() * self.cycle_area(1.)
                    + self.cycle_area((time % period) / period));
        }
        self.cycle_area(time)
    }

    fn cycle_area(&self, time: f64) -> f64 {
        let [a, b] = self.fade_in.map(f64::from);
        let [c, d] = self.fade_out.map(f64::from);
        let [lo, hi] = self.within.unwrap_or([0.0, f32::MAX]).map(f64::from);
        let start = lo.max(a).max(0.);
        let end = if d > 0. {
            time.min(hi).min(d)
        } else {
            time.min(hi)
        };
        if end <= start {
            return 0.;
        }
        let mut area = end - start;
        let sq = |v: f64| v * v;
        if b > a {
            area -= (sq((b - start).max(0.)) - sq((b - end).max(0.))) / (2. * (b - a));
        }
        let c = c.max(b).max(a);
        if d > c {
            area -= (sq((end - c).max(0.)) - sq((start - c).max(0.))) / (2. * (d - c));
        }
        area.max(0.)
    }

    /// Whether the function runs at `age`: its window is open and its control points are set.
    /// A getter that cannot count the gap leaves a function it cannot feed out the same way.
    #[must_use]
    pub fn is_running(&self, age: f32, points: &ControlPoints) -> bool {
        self.is_open(age) && self.is_fed(points)
    }

    /// Gate strength at `age` modulated by `strength_cp` when present.
    #[must_use]
    pub fn strength_at(&self, age: f32, points: &ControlPoints) -> f32 {
        let base = self.strength(age);
        match self.strength_cp {
            Some(cp_s) if base > 0.0 => base * cp_s.eval(points),
            _ => base,
        }
    }

    #[must_use]
    pub fn is_open(&self, age: f32) -> bool {
        self.strength(age) > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scalar::Curve;

    #[test]
    fn strength_age_curve_evaluates_and_clamps_to_unit_interval() {
        let curve = Curve::new(
            &[
                [0.0, 0.0, 0.0, 0.0],
                [1.0, 0.5, 0.0, 0.0],
                [2.0, 4.0, 0.0, 0.0],
            ],
            [0.0, 4.0],
            false,
        )
        .expect("valid curve");
        let gate = Gate {
            strength_age: Some(Arc::new(ScalarMapping::Curve(Arc::new(curve)))),
            ..Gate::default()
        };
        assert!(!gate.is_step());
        assert!(!gate.is_unbounded());
        assert_eq!(gate.strength(0.0), 0.0);
        assert!((gate.strength(1.0) - 0.5).abs() < 1e-4);
        assert_eq!(gate.strength(2.0), 1.0);
        assert_eq!(gate.strength(10.0), 1.0);
    }
}
