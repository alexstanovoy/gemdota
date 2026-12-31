//! How a ball turns on its way.
use super::facing_quat;
use dotaoss_proto::Angle;
use gemdota_gpu_types::Transform as Place;
use glam::{Quat, Vec3};

/// Farther than this between two ticks it was moved and did not roll, in world units.
const JUMP: f32 = 400.0;

/// A ball on its way. Its turn follows from all of the way it took, and not from what was drawn
/// before, for it to be the same however many frames are drawn and after any jump in a recording.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rolled {
    radius: f32,
    from: Place,
    turn: Quat,
}

impl Rolled {
    /// One that has gone this way, tick by tick. It set out turned as it faced.
    pub fn along(way: &[Place], radius: f32) -> Option<Self> {
        let (&first, rest) = way.split_first()?;
        let set_out = Self {
            radius: radius.max(1.0),
            from: first,
            turn: facing(first),
        };
        let ball = rest.iter().fold(set_out, |ball, &spot| Self {
            turn: ball.turn_at(spot),
            from: spot,
            ..ball
        });
        Some(ball)
    }

    /// Its turn in the world once it is there. Its top goes the way it goes, and its girth takes it
    /// once around.
    pub fn turn_at(&self, there: Place) -> Quat {
        let [x, y] = [0, 1].map(|axis| {
            let way = i64::from(there.xy[axis]) - i64::from(self.from.xy[axis]);
            way as f32 / 65536.0
        });
        let way = Vec3::new(x, y, 0.0);
        if way.length() > JUMP {
            return facing(there);
        }
        let Some(axis) = Vec3::Z.cross(way).try_normalize() else {
            return self.turn;
        };
        let rolled = Quat::from_axis_angle(axis, way.length() / self.radius);
        (rolled * self.turn).normalize()
    }

    /// Its turns at both ends of a tick, each for a body that faces as it does there. What is
    /// between them is mixed, so both are on one side of the sphere of turns.
    pub fn over(&self, ends: [Place; 2]) -> [Quat; 2] {
        let [one, other] = ends.map(|end| facing(end).inverse() * self.turn_at(end));
        [one, if one.dot(other) < 0.0 { -other } else { other }]
    }
}

fn facing(place: Place) -> Quat {
    facing_quat(Angle {
        brads: place.facing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    /// That of `dota_hero_blob_ball_radius`.
    const RADIUS: f32 = 130.0;

    fn place(at: Vec3, facing: u16) -> Place {
        Place {
            xy: [at.x, at.y].map(|v| (v * 65536.0).round() as i32),
            facing,
        }
    }

    fn at(at: Vec3) -> Place {
        place(at, 0)
    }

    /// A ball that has gone this way in so many ticks, and then to these places.
    fn gone(way: Vec3, ticks: u32, then: &[Place]) -> Rolled {
        let spots = (0..=ticks).map(|tick| at(way * (tick as f32 / ticks as f32)));
        let spots: Vec<_> = spots.chain(then.iter().copied()).collect();
        Rolled::along(&spots, RADIUS).expect("a way")
    }

    fn along(way: Vec3, ticks: u32) -> Rolled {
        gone(way, ticks, &[])
    }

    #[test]
    fn its_top_goes_forward_and_its_girth_takes_it_once_around() {
        let quarter = RADIUS * FRAC_PI_2;
        let top = along(Vec3::X * quarter, 30).turn * Vec3::Z;
        assert!(top.abs_diff_eq(Vec3::X, 1e-3), "{top}");
        let girth = 4.0 * quarter;
        assert!((girth - 816.8).abs() < 0.1, "{girth}");
        for mark in [Vec3::X, Vec3::Y, Vec3::Z] {
            let back = along(Vec3::Y * girth, 120).turn * mark;
            assert!(back.abs_diff_eq(mark, 2e-3), "{mark}: {back}");
        }
    }

    /// The game turns it by its way over its radius, backwards, about its way × up.
    #[test]
    fn it_turns_as_the_code_of_the_game_does() {
        let way = Vec3::new(30.0, -40.0, 0.0);
        let game = Quat::from_axis_angle(way.cross(Vec3::Z).normalize(), -way.length() / RADIUS);
        assert!(along(way, 1).turn.angle_between(game) < 1e-3);
    }

    #[test]
    fn between_two_ticks_it_is_on_the_way_from_one_turn_to_the_other() {
        let ball = along(Vec3::X * 300.0, 15);
        let next = Vec3::X * 320.0;
        let halfway = ball.turn_at(at(Vec3::X * 310.0));
        let [from, to] = [ball.turn, ball.turn_at(at(next))];
        assert!((from.angle_between(halfway) - 10.0 / RADIUS).abs() < 1e-3);
        assert!((halfway.angle_between(to) - 10.0 / RADIUS).abs() < 1e-3);
        let ahead = gone(Vec3::X * 300.0, 15, &[at(next)]);
        assert!(ahead.turn.angle_between(to) < 1e-3);
    }

    #[test]
    fn its_turns_are_told_as_of_a_body_that_faces_as_it_does() {
        let ball = along(Vec3::X * 700.0, 35);
        let ends = [
            place(Vec3::X * 700.0, 1 << 14),
            place(Vec3::X * 720.0, 1 << 15),
        ];
        let turns = ball.over(ends);
        for (end, turn) in ends.into_iter().zip(turns) {
            let whole = facing(end) * turn;
            assert!(whole.angle_between(ball.turn_at(end)) < 1e-3);
        }
        assert!(turns[0].dot(turns[1]) >= 0.0);
    }

    /// Of a way without an end only every other spot is kept, over and over.
    #[test]
    fn a_ball_on_a_winding_way_is_turned_much_the_same_by_fewer_spots() {
        let spot = |tick: u16| {
            let turned = f32::from(tick) / 90.0;
            at(Quat::from_rotation_z(turned) * Vec3::X * 1_600.0)
        };
        let turn = |every: usize| {
            let way: Vec<_> = (0..=960).step_by(every).map(spot).collect();
            Rolled::along(&way, RADIUS).expect("a way").turn
        };
        for every in [2, 4, 8] {
            let apart = turn(every).angle_between(turn(1)).to_degrees();
            assert!(apart < 5.0, "every {every}: {apart}");
        }
    }

    #[test]
    fn a_ball_that_has_not_moved_is_turned_as_it_faces() {
        let still = place(Vec3::X, 1 << 13);
        let ball = Rolled::along(&[still], RADIUS).expect("a way");
        assert_eq!(ball.turn_at(place(Vec3::X, 1 << 15)), facing(still));
        assert!(Rolled::along(&[], RADIUS).is_none());
    }

    #[test]
    fn a_jump_sets_it_out_anew_as_it_faces() {
        let far = place(Vec3::X * 2_000.0, 1 << 14);
        assert_eq!(gone(Vec3::X * 300.0, 15, &[far]).turn, facing(far));
        let near = place(Vec3::X * 310.0, 1 << 14);
        assert_ne!(gone(Vec3::X * 300.0, 15, &[near]).turn, facing(near));
    }
}
