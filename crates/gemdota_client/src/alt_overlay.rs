//! What build 7029 lays over the ground while Alt is held: how far every tower reaches, and the
//! box of every camp of neutrals. Its own effects draw both.
use crate::effects::Marker;
use dotaoss_core::engine_constants::HULL_HERO;
use dotaoss_proto::{Team, UnitKind, UnitView, Vec2};
use gemdota_assets::{
    CampBox,
    constants::{CAMP_BOX_COLOR, CAMP_BOX_PARTICLE, TOWER_RANGE_PARTICLE},
};
use gemdota_engine::api::{TerrainGrid, WorldFrame};

/// Farther from what the camera looks at than anything it shows.
const SHOWN_WITHIN: i32 = 6000;
/// The effects hold twice as many marks at once. The other half is for what blows throw up.
const MOST: usize = 32;

/// Points of [`TOWER_RANGE_PARTICLE`] by what they mean, as its file names them.
mod tower_point {
    pub const PLACE: u8 = 0;
    pub const CENTRE: u8 = 2;
    pub const RADIUS: u8 = 3;
    /// Whether it shoots at the hero. The ring is brighter then, and a line leads to its target.
    pub const IS_AIMING: u8 = 6;
    pub const IS_ENEMY: u8 = 16;
}

/// Points of [`CAMP_BOX_PARTICLE`]. Its corners are the first four.
mod camp_point {
    pub const COLOUR: u8 = 15;
    pub const HAS_COLOUR: u8 = 16;
}

/// What of it the settings ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub tower_ranges: bool,
    pub camps: bool,
}

#[derive(Debug, Default)]
pub struct AltOverlay {
    is_held: bool,
    camps: Vec<CampBox>,
}

impl AltOverlay {
    pub fn is_held(&self) -> bool {
        self.is_held
    }

    pub fn hold(&mut self, is_held: bool) {
        self.is_held = is_held;
    }

    pub fn set_camps(&mut self, camps: &[CampBox]) {
        self.camps = camps.to_vec();
    }

    /// What to show around `focus`. Nothing while Alt is up.
    #[must_use]
    pub fn markers(
        &self,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
        viewer: Option<Team>,
        focus: Vec2,
        shown: Shown,
    ) -> Vec<Marker> {
        if !self.is_held {
            return Vec::new();
        }
        let is_near = |at: Vec2| {
            let near = |a: i32, b: i32| a.abs_diff(b) <= SHOWN_WITHIN as u32;
            near(at.x.to_int(), focus.x.to_int()) && near(at.y.to_int(), focus.y.to_int())
        };
        let place = |at: Vec2| {
            let axes = [at.x.raw, at.y.raw, terrain.height_at(at).raw];
            axes.map(|raw| raw as f32 / 65536.0)
        };
        let units = frame.units().map(|unit| unit.observation());
        let towers =
            units.filter(|unit| unit.kind == UnitKind::Tower && unit.hp > 0 && is_near(unit.pos));
        let towers = towers.filter(|_| shown.tower_ranges);
        let towers = towers.map(|tower| {
            let at = place(tower.pos);
            let is_enemy = tower.team != viewer.unwrap_or(Team::Radiant);
            let mark = Marker {
                key: u64::from(tower.id.index()),
                system: TOWER_RANGE_PARTICLE,
                points: vec![
                    (tower_point::PLACE, at),
                    (tower_point::CENTRE, at),
                    (tower_point::RADIUS, [reach(tower), 0.0, 0.0]),
                    (tower_point::IS_AIMING, told(false)),
                    (tower_point::IS_ENEMY, told(is_enemy)),
                ],
            };
            (tower.pos, mark)
        });
        let camps = (0_u64..).zip(&self.camps);
        let camps = camps.filter(|_| shown.camps);
        let camps = camps.filter(|(_, camp)| is_near(Vec2::from_ints(camp.min[0], camp.min[1])));
        let camps = camps.map(|(index, camp)| {
            let [[west, south], [east, north]] = [camp.min, camp.max];
            let corners = [[west, south], [east, south], [east, north], [west, north]];
            let corners = (0_u8..).zip(corners);
            let corners = corners.map(|(point, [x, y])| (point, place(Vec2::from_ints(x, y))));
            let colour = [
                (camp_point::COLOUR, CAMP_BOX_COLOR),
                (camp_point::HAS_COLOUR, told(true)),
            ];
            let mark = Marker {
                key: 1 << 32 | index,
                system: CAMP_BOX_PARTICLE,
                points: corners.chain(colour).collect(),
            };
            (Vec2::from_ints(west, south), mark)
        });
        nearest(focus, towers.chain(camps).collect())
    }
}

/// As many of the marks as there may be. The farthest are far off the screen.
fn nearest(focus: Vec2, mut marks: Vec<(Vec2, Marker)>) -> Vec<Marker> {
    if marks.len() > MOST {
        marks.sort_by_key(|(at, _)| (*at - focus).length_squared());
        marks.truncate(MOST);
    }
    marks.into_iter().map(|(_, mark)| mark).collect()
}

/// What a point holds that an effect asks yes or no.
fn told(answer: bool) -> [f32; 3] {
    [f32::from(u8::from(answer)), 0.0, 0.0]
}

/// How near the middle of a hero may come to that of a tower before it is shot at.
fn reach(tower: &UnitView) -> f32 {
    let edges = tower.attack_range.raw.saturating_add(tower.bound.raw);
    edges as f32 / 65536.0 + HULL_HERO.0 as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_farthest_marks_make_room_for_what_blows_throw_up() {
        let focus = Vec2::from_ints(1_000, 1_000);
        let marks = |count: u64| {
            let marks = (0..count).map(|key| {
                let mark = Marker {
                    key,
                    system: CAMP_BOX_PARTICLE,
                    points: Vec::new(),
                };
                (Vec2::from_ints(5_000 - 100 * key as i32, 1_000), mark)
            });
            let kept = nearest(focus, marks.collect());
            let mut keys: Vec<_> = kept.iter().map(|mark| mark.key).collect();
            keys.sort_unstable();
            keys
        };
        assert_eq!(marks(32), (0..32).collect::<Vec<_>>());
        assert_eq!(marks(40), (8..40).collect::<Vec<_>>());
    }

    #[test]
    fn a_tower_reaches_as_far_as_the_ring_the_game_draws() {
        // Measured on a picture of build 7029: 871 units, give or take one.
        let def = dotaoss_core::tower_def(1);
        let around = def.attack_range + def.bound + HULL_HERO.0;
        assert_eq!(around, 871);
    }
}
