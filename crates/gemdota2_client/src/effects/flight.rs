//! The visible flight of a homing missile.
//!
//! The simulation moves a point from the centre of one unit to the centre of another. What a
//! viewer sees leaves an attachment of the thrower's posed model for one of the target's, and is
//! done once the target's size reaches it. Both start and land together, so the visible one
//! keeps its own pace.

use super::{ControlPoint, ControlPoints, CpIndex, FxVec3, Quat};
use crate::cast::AttachmentPose;
use glam::Vec2;

// Stock's control points of a homing missile. The first is where it was let go.
/// The point it homes on.
pub(super) const LANDING: CpIndex = control_point(1);
/// Its speed, along X.
const SPEED: CpIndex = control_point(2);
/// The missile itself.
const BODY: CpIndex = control_point(3);
/// The hand that let it go, wherever that has moved since.
pub(super) const HAND: CpIndex = control_point(9);

const fn control_point(index: usize) -> CpIndex {
    CpIndex::new(index).expect("a control point")
}

/// A homing missile on one frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sighting {
    pub micros: i64,
    /// Where the simulation has it, and the centre of what it homes on.
    pub missile: Vec2,
    pub target: Vec2,
    /// The point it is seen to home on, and how near to it, over the ground, it is done.
    pub landing: AttachmentPose,
    pub reach: f32,
    /// How fast the simulated point moves, in units a second.
    pub speed: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Flight {
    /// Where the simulated missile started.
    from: Vec2,
    /// Where the visible one was let go, turned as its thrower stood.
    launch: AttachmentPose,
    body: FxVec3,
    seen: Sighting,
}

impl Flight {
    pub fn new(from: Vec2, launch: AttachmentPose, seen: Sighting) -> Self {
        let mut flight = Self {
            from,
            launch,
            body: launch.position,
            seen,
        };
        flight.follow(seen);
        flight
    }

    pub fn follow(&mut self, seen: Sighting) {
        let start = self.launch.position;
        let end = self.end(&seen);
        let share = self.share_flown(&seen);
        let ahead = (start.truncate() - self.from).lerp(end.truncate() - seen.target, share);
        let height = start.z + (end.z - start.z) * share;
        self.body = (seen.missile + ahead).extend(height);
        self.seen = seen;
    }

    pub fn body(&self) -> FxVec3 {
        self.body
    }

    pub fn speed(&self) -> f32 {
        self.seen.speed
    }

    /// When the missile was let go.
    pub fn started(&self) -> i64 {
        let flown = (self.seen.missile - self.from).length() / self.seen.speed;
        self.seen.micros - libm::roundf(flown * 1_000_000.0) as i64
    }

    /// Where on the straight way to its landing it is done.
    fn end(&self, seen: &Sighting) -> FxVec3 {
        let way = seen.landing.position - self.launch.position;
        let level = way.truncate().length();
        if level > seen.reach {
            seen.landing.position - way * (seen.reach / level)
        } else {
            self.launch.position
        }
    }

    fn share_flown(&self, seen: &Sighting) -> f32 {
        let flown = (seen.missile - self.from).length();
        let left = (seen.target - seen.missile).length();
        if flown + left > 0.0 {
            flown / (flown + left)
        } else {
            1.0
        }
    }

    /// The pace at which the visible missile is done when the simulated one lands.
    fn visible_speed(&self) -> f32 {
        let seen = &self.seen;
        let end = self.end(seen);
        let left = (seen.target - seen.missile).length();
        // Next to the target the ratio is that of the whole flight.
        let (visible, simulated) = if left > 1.0 {
            ((end - self.body).length(), left)
        } else {
            let visible = end - self.launch.position;
            (visible.length(), (seen.target - self.from).length())
        };
        if simulated > 0.0 {
            seen.speed * visible / simulated
        } else {
            seen.speed
        }
    }

    /// Whether a missile gone by `micros` could have reached its target. One that could not was
    /// dodged, or lost its target.
    pub fn landed(&self, micros: i64, tick: f32) -> bool {
        let gone = (micros - self.seen.micros).max(0) as f32 / 1_000_000.0;
        let left = (self.seen.target - self.seen.missile).length();
        left <= self.seen.speed * (gone + tick)
    }

    /// The control points as they were when it was let go. The first stays as it is.
    pub fn launched(&self) -> ControlPoints {
        let AttachmentPose { position, rotation } = self.launch;
        let mut points = ControlPoints::default();
        points.set_transform(CpIndex::ORIGIN, position, rotation);
        points.set_transform(HAND, position, rotation);
        self.place_at(position, &mut points);
        points
    }

    /// Move the control points on with the missile.
    pub fn place(&self, points: &mut ControlPoints) {
        self.place_at(self.body, points);
    }

    fn place_at(&self, body: FxVec3, points: &mut ControlPoints) {
        let speed = self.visible_speed();
        let landing = self.seen.landing;
        let rotation = toward(landing.position - body);
        points.set_transform(LANDING, landing.position, landing.rotation);
        points.set_transform(SPEED, FxVec3::X * speed, Quat::IDENTITY);
        points.set(
            BODY,
            ControlPoint {
                pos: body,
                orientation: rotation,
                entity_velocity: rotation * FxVec3::X * speed,
                ..ControlPoint::default()
            },
        );
    }

    /// Put the missile where it is done.
    pub fn land(&mut self, points: &mut ControlPoints) {
        self.body = self.end(&self.seen);
        let arrived = ControlPoint {
            pos: self.body,
            entity_velocity: FxVec3::ZERO,
            ..points[BODY].clone()
        };
        points.set(BODY, arrived);
    }
}

/// The turn that points X along `direction` and keeps Y level.
fn toward(direction: FxVec3) -> Quat {
    let level = libm::hypotf(direction.x, direction.y);
    let yaw = if level > 0.0 {
        libm::atan2f(direction.y, direction.x)
    } else {
        0.0
    };
    let pitch = libm::atan2f(-direction.z, level);
    about(FxVec3::Z, yaw) * about(FxVec3::Y, pitch)
}

fn about(axis: FxVec3, angle: f32) -> Quat {
    let v = axis * libm::sinf(angle * 0.5);
    Quat::from_xyzw(v.x, v.y, v.z, libm::cosf(angle * 0.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(x: f32, y: f32, z: f32) -> AttachmentPose {
        AttachmentPose {
            position: FxVec3::new(x, y, z),
            rotation: Quat::IDENTITY,
        }
    }

    const RELEASE: FxVec3 = FxVec3::new(60.0, 20.0, 150.0);

    /// A thrower at the origin that lets go 60 ahead, 20 to the side and 150 up, and a target
    /// 600 away hit 100 up, on its near side, that reaches 53 far: a tenth of the way.
    fn sighting(missile: f32, micros: i64) -> Sighting {
        Sighting {
            micros,
            missile: Vec2::new(missile, 0.0),
            target: Vec2::new(600.0, 0.0),
            landing: pose(590.0, 20.0, 100.0),
            reach: 53.0,
            speed: 1200.0,
        }
    }

    /// By a thrower that faces a quarter turn off its target.
    fn thrown(missile: f32, micros: i64) -> Flight {
        let launch = AttachmentPose {
            position: RELEASE,
            rotation: about(FxVec3::Z, core::f32::consts::FRAC_PI_2),
        };
        Flight::new(Vec2::ZERO, launch, sighting(missile, micros))
    }

    fn placed(flight: &Flight) -> ControlPoints {
        let mut points = flight.launched();
        flight.place(&mut points);
        points
    }

    #[test]
    fn a_missile_leaves_the_hand_and_is_done_where_its_target_reaches() {
        let mut flight = thrown(0.0, 0);
        assert_eq!(flight.body(), RELEASE);
        flight.follow(sighting(600.0, 500_000));
        assert_eq!(flight.body(), FxVec3::new(537.0, 20.0, 105.0));
    }

    #[test]
    fn a_missile_thrown_from_within_its_targets_reach_is_done_at_once() {
        let near = Sighting {
            reach: 600.0,
            ..sighting(300.0, 250_000)
        };
        let launch = thrown(0.0, 0).launch;
        assert_eq!(Flight::new(Vec2::ZERO, launch, near).body(), RELEASE);
    }

    #[test]
    fn the_launch_point_stays_while_the_missile_flies() {
        let mut flight = thrown(0.0, 0);
        let mut points = flight.launched();
        flight.follow(sighting(300.0, 250_000));
        flight.place(&mut points);
        let launch = &points[CpIndex::ORIGIN];
        assert_eq!(launch.pos, RELEASE);
        assert!((launch.orientation * FxVec3::X - FxVec3::Y).length() < 1e-6);
        assert_eq!(points[LANDING].pos, FxVec3::new(590.0, 20.0, 100.0));
        assert_eq!(points[BODY].pos, FxVec3::new(298.5, 20.0, 127.5));
    }

    #[test]
    fn the_point_of_the_hand_is_left_to_the_thrower_once_the_missile_is_gone() {
        let mut flight = thrown(0.0, 0);
        let mut points = flight.launched();
        assert_eq!(points[HAND].pos, RELEASE);
        let lowered = pose(40.0, 0.0, 90.0);
        points.set_transform(HAND, lowered.position, lowered.rotation);
        flight.follow(sighting(300.0, 250_000));
        flight.place(&mut points);
        flight.land(&mut points);
        assert_eq!(points[HAND].pos, lowered.position);
    }

    #[test]
    fn a_missile_hands_on_its_velocity_until_it_is_done() {
        let mut flight = thrown(300.0, 250_000);
        let mut points = placed(&flight);
        let speed = points[SPEED].pos.x;
        assert!(speed > 0.0);
        assert!((points[BODY].entity_velocity.length() - speed).abs() < 0.01);
        flight.land(&mut points);
        assert_eq!(points[BODY].entity_velocity, FxVec3::ZERO);
    }

    #[test]
    fn a_missile_at_the_given_speed_arrives_with_the_simulated_one() {
        let mut flight = thrown(0.0, 0);
        let mut body = flight.body();
        let step = 1200.0 / 60.0;
        for frame in 1..=30_u16 {
            let speed = placed(&flight)[SPEED].pos.x;
            let way = flight.seen.landing.position - body;
            body += way.normalize() * (speed / 60.0);
            flight.follow(sighting(f32::from(frame) * step, i64::from(frame) * 16_667));
            assert!((body - flight.body()).length() < 0.01);
        }
        assert!((body - FxVec3::new(537.0, 20.0, 105.0)).length() < 0.01);
    }

    #[test]
    fn a_missile_first_seen_in_flight_was_let_go_earlier() {
        assert_eq!(thrown(300.0, 1_000_000).started(), 750_000);
    }

    #[test]
    fn a_missile_lands_only_when_it_could_have_reached_its_target() {
        let tick = 0.04;
        assert!(thrown(570.0, 0).landed(16_667, tick));
        assert!(!thrown(300.0, 0).landed(16_667, tick));
    }

    #[test]
    fn landing_leaves_the_missile_as_near_as_its_target_reaches() {
        let mut flight = thrown(570.0, 0);
        let mut points = placed(&flight);
        flight.land(&mut points);
        let [homed_on, body] = [LANDING, BODY].map(|index| points[index].pos);
        assert_eq!(body, FxVec3::new(537.0, 20.0, 105.0));
        assert_eq!((homed_on - body).truncate().length(), 53.0);
    }

    #[test]
    fn a_missile_faces_where_it_is_going() {
        let facing = placed(&thrown(0.0, 0))[BODY].orientation;
        let way = FxVec3::new(530.0, 0.0, -50.0).normalize();
        assert!((facing * FxVec3::X - way).length() < 1e-5);
        assert!((facing * FxVec3::Y).z.abs() < 1e-6);
    }
}
