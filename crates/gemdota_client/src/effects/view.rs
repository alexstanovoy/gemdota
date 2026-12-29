//! What of the map somebody looks at. There is more going on than is worth working out at once, so
//! only what is near that is.
use super::FxVec3;
use crate::fog::FogGrid;
use dotaoss_proto::Vec2;

/// Farther from what the camera looks at than anything it shows from its usual height.
const STARTS_WITHIN: f32 = 2800.0;
/// Farther still, for a view that goes to and fro not to start the same effect over and over.
const RUNS_WITHIN: f32 = 3400.0;

/// What of the map somebody looks at, and what of it they can see.
#[derive(Clone, Copy)]
pub struct MapView<'a> {
    pub focus: Vec2,
    pub fog: &'a FogGrid,
    /// What the fog lies over. None where there is none.
    pub bounds: Option<[f32; 4]>,
}

impl MapView<'_> {
    /// Whether what is at a place is near enough to be worked out. What `runs` already may be a
    /// little farther away.
    pub(super) fn is_near(&self, place: FxVec3, runs: bool) -> bool {
        let reach = if runs { RUNS_WITHIN } else { STARTS_WITHIN };
        let [x, y] = [self.focus.x, self.focus.y].map(|axis| axis.to_f32());
        (place.x - x).abs() <= reach && (place.y - y).abs() <= reach
    }

    /// Which part of the map it looks at. Within one it goes less far than what tells the reach of
    /// what runs from that of what starts.
    pub(super) fn part(&self) -> [i32; 2] {
        const PARTS: u32 = 16 + 8;
        [self.focus.x, self.focus.y].map(|axis| axis.raw >> PARTS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_runs_may_be_farther_away_than_what_starts() {
        let fog = FogGrid::new(1);
        let view = MapView {
            focus: Vec2::from_ints(100, 0),
            fog: &fog,
            bounds: None,
        };
        let near = |x, runs| view.is_near(FxVec3::new(x, 0.0, 500.0), runs);
        assert!(near(2900.0, false) && near(3500.0, true));
        assert!(!near(3000.0, false) && near(3000.0, true));
        assert!(!near(3501.0, true));
    }
}
