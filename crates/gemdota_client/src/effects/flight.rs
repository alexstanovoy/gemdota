//! The visible flight of a homing missile.
//!
//! The simulation moves a point from the centre of one unit to the centre of another. What a
//! viewer sees leaves an attachment of the thrower's posed model for one of the target's, and is
//! done once the target's size reaches it. Both start and land together, so the visible one
//! goes at a pace of its own.

use super::{ControlPoint, ControlPoints, CpIndex, FxVec3, Quat};
use crate::cast::AttachmentPose;
use gemdota_particles::turn_toward;
use glam::Vec2;

// Stock's control points of a homing missile. The first is where it was let go.
/// The point it homes on.
pub(super) const LANDING: CpIndex = control_point(1);
/// How fast one that flies straight on goes, and where to.
const VELOCITY: CpIndex = control_point(1);
/// How fast it goes, along X. Stock's missiles read it as the speed limit of a particle that flies
/// to the point it homes on by itself.
const SPEED: CpIndex = control_point(2);
/// The missile itself.
pub(super) const BODY: CpIndex = control_point(3);
/// The hand that let it go, wherever that has moved since.
pub(super) const HAND: CpIndex = control_point(9);

const fn control_point(index: usize) -> CpIndex {
    CpIndex::new(index).expect("a control point")
}

/// The control points of a missile that flies straight on. Its system moves it by itself: it is told
/// where it sets out, which way it faces there, and then only how fast it goes, along each axis.
pub(super) fn place_unguided(from: FxVec3, velocity: Vec2, points: &mut ControlPoints) {
    let facing = Quat::from_rotation_z(libm::atan2f(velocity.y, velocity.x));
    points.set_transform(CpIndex::ORIGIN, from, facing);
    tell_velocity(velocity, points);
}

pub(super) fn velocity_of(points: &ControlPoints) -> Vec2 {
    points[VELOCITY].pos.truncate()
}

pub(super) fn tell_velocity(velocity: Vec2, points: &mut ControlPoints) {
    points.set_transform(VELOCITY, velocity.extend(0.0), Quat::IDENTITY);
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
    /// Target hull radius where simulated attack missiles impact before reaching `target` center.
    pub strike_radius: f32,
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
    /// When it got there, and the speed at which it came from where it had been.
    since: i64,
    pace: f32,
    seen: Sighting,
}

impl Flight {
    pub fn new(from: Vec2, launch: AttachmentPose, seen: Sighting) -> Self {
        let mut flight = Self {
            from,
            launch,
            body: launch.position,
            since: 0,
            pace: seen.speed,
            seen,
        };
        flight.since = flight.started();
        let simulated = (seen.target - from).length();
        if simulated > 0.0 {
            let visible = (flight.end(&seen) - launch.position).length();
            flight.pace *= visible / simulated;
        }
        flight.follow(seen);
        flight
    }

    pub fn follow(&mut self, seen: Sighting) {
        let start = self.launch.position;
        let end = self.end(&seen);
        let share = self.share_flown(&seen);
        let ahead = (start.truncate() - self.from).lerp(end.truncate() - seen.target, share);
        let height = start.z + (end.z - start.z) * share;
        self.go_to((seen.missile + ahead).extend(height), seen.micros);
        self.seen = seen;
    }

    fn go_to(&mut self, place: FxVec3, micros: i64) {
        let seconds = (micros - self.since) as f32 / 1_000_000.0;
        if seconds > 0.0 {
            // Stock takes a limit of 0 for none.
            self.pace = ((place - self.body).length() / seconds).max(1.0);
        }
        self.body = place;
        self.since = micros;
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

    /// Whether a missile gone by `micros` could have reached its target. One that could not was
    /// dodged, or lost its target.
    pub fn landed(&self, micros: i64, tick: f32) -> bool {
        let gone = (micros - self.seen.micros).max(0) as f32 / 1_000_000.0;
        let left = (self.seen.target - self.seen.missile).length();
        left <= self.seen.strike_radius + self.seen.speed * (gone + tick)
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
        let landing = self.seen.landing;
        let rotation = turn_toward(landing.position - body);
        points.set_transform(LANDING, landing.position, landing.rotation);
        points.set_transform(SPEED, FxVec3::X * self.pace, Quat::IDENTITY);
        points.set(
            BODY,
            ControlPoint {
                pos: body,
                orientation: rotation,
                entity_velocity: rotation * FxVec3::X * self.pace,
                ..ControlPoint::default()
            },
        );
    }

    /// Put the missile where it is done. It is gone by `micros`.
    pub fn land(&mut self, micros: i64, points: &mut ControlPoints) {
        self.go_to(self.end(&self.seen), micros);
        self.place(points);
        let arrived = ControlPoint {
            entity_velocity: FxVec3::ZERO,
            ..points[BODY].clone()
        };
        points.set(BODY, arrived);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota_particles::turn_about;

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
            strike_radius: 0.0,
            speed: 1200.0,
        }
    }

    /// By a thrower that faces a quarter turn off its target.
    fn thrown(missile: f32, micros: i64) -> Flight {
        let launch = AttachmentPose {
            position: RELEASE,
            rotation: turn_about(FxVec3::Z, core::f32::consts::FRAC_PI_2),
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
        flight.land(500_000, &mut points);
        assert_eq!(points[HAND].pos, lowered.position);
    }

    #[test]
    fn a_missile_hands_on_its_velocity_until_it_is_done() {
        let mut flight = thrown(300.0, 250_000);
        let mut points = placed(&flight);
        let speed = points[SPEED].pos.x;
        assert!(speed > 0.0);
        assert!((points[BODY].entity_velocity.length() - speed).abs() < 0.01);
        flight.land(500_000, &mut points);
        assert_eq!(points[BODY].entity_velocity, FxVec3::ZERO);
    }

    /// The simulated missile lands on a whole tick, which it seldom needs all of. Frames come when
    /// they do.
    #[test]
    fn what_flies_by_itself_at_the_given_speed_stays_with_the_missile_on_any_frames() {
        const TICK: i64 = 33_333;
        const STEP: f32 = 40.0;
        // 540 units apart: the fourteenth step is half as long.
        const LANDS: i64 = 14 * TICK;
        let simulated = |micros: i64| {
            let ticks = (micros / TICK) as f32;
            let into = (micros % TICK) as f32 / TICK as f32;
            let start = ticks * STEP;
            start + (540.0 - start).min(STEP) * into
        };
        for every in [2_000, 6_944, 16_667, TICK, 50_000] {
            let sighting = |micros| Sighting {
                target: Vec2::new(540.0, 0.0),
                ..sighting(simulated(micros), micros)
            };
            let first = every.min(TICK);
            let mut flight = Flight::new(Vec2::ZERO, pose(60.0, 20.0, 150.0), sighting(first));
            let mut points = placed(&flight);
            let mut head = points[CpIndex::ORIGIN].pos;
            let mut last = 0;
            for frame in 0.. {
                let micros = first + frame * every;
                if micros < LANDS {
                    flight.follow(sighting(micros));
                    flight.place(&mut points);
                } else {
                    flight.land(micros, &mut points);
                }
                let way = points[LANDING].pos - head;
                let seconds = (micros - last) as f32 / 1_000_000.0;
                head += way.normalize() * (points[SPEED].pos.x * seconds);
                let off = (head - points[BODY].pos).length();
                assert!(
                    off < 0.1,
                    "{off} off {micros} us into it, drawn every {every}"
                );
                if micros >= LANDS {
                    break;
                }
                last = micros;
            }
        }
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
        flight.land(500_000, &mut points);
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
