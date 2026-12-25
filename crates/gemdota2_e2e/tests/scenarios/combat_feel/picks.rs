//! The pointer on a body that runs, strikes and is struck stays on it from frame to frame.
use super::live::Player;
use dotaoss_proto::{ActionPhaseView, Cheat, EntityId, UnitActionPhase, UnitKind, Vec2};
use gemdota2_engine::api::{AllyClick, Gesture};
use gemdota2_testkit::{Expected, expect};

/// How the pointer fares on a unit, frame by frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tries {
    frames: u32,
    /// With the pointer on nobody, and on someone else who stands before it.
    lost: u32,
    others: u32,
    /// The frames in which it was on its way, and in which it struck.
    runs: u32,
    strikes: u32,
}

impl Player {
    /// Keeps the pointer so high on the middle of a unit for some frames.
    fn hover(&mut self, unit: EntityId, waist: i64, frames: u32) -> Tries {
        let mut tries = Tries::default();
        let mut before: Option<Vec2> = None;
        for _ in 0..frames {
            let now = self.ear.now();
            let snap = self.ear.client.match_snapshot(now);
            let frame = snap.frame.as_ref().expect("a match in view");
            let drawn = frame.unit(unit).expect("the unit is still there");
            let (spot, action) = (drawn.position(), drawn.observation().action_phase);
            tries.frames += 1;
            tries.runs += u32::from(before.is_some_and(|before| before != spot));
            let winds_up = |act: ActionPhaseView| act.phase == UnitActionPhase::AttackWindup;
            tries.strikes += u32::from(action.is_some_and(winds_up));
            before = Some(spot);
            self.point(spot, waist);
            let hovered = self.ear.client.hovered_unit();
            tries.lost += u32::from(hovered.is_none());
            tries.others += u32::from(hovered.is_some_and(|other| other != unit));
            self.ear.frame();
        }
        tries
    }
}

#[test]
fn the_pointer_stays_on_whoever_runs_and_strikes_beneath_it() {
    const WAIST: i64 = 70;
    let mut player = Player::with(&[]);
    let hero = player.hero();
    let ahead = Vec2::from_ints(hero.pos.x.to_int() + 700, hero.pos.y.to_int() + 500);
    player.point(ahead, 0);
    player.hold(Gesture::Context(AllyClick::Follow));
    let runs = player.hover(hero.id, WAIST, 90);
    player.ear.seconds(3);
    let hero = player.hero();
    let at = Vec2::from_ints(hero.pos.x.to_int() + 150, hero.pos.y.to_int());
    player.ear.cheat(Cheat::CreateCreeps { enemy: true, at });
    player.ear.frames(10);
    let creep = player.nearest(UnitKind::CreepMelee);
    let creep = player.hover(creep.id, 40, 30);
    let target = player.nearest(UnitKind::CreepMelee);
    player.point(target.pos, 40);
    player.hold(Gesture::Context(AllyClick::Follow));
    let strikes = player.hover(hero.id, WAIST, 120);
    // In the crowd of a wave one creep may well stand before another.
    let seen = [runs.runs > 30, creep.strikes > 5, strikes.strikes > 20];
    expect(
        (
            seen,
            [runs, creep, strikes].map(|tries| tries.lost),
            runs.others,
            strikes.others,
        ),
        Expected::contract("it never slips off", ([true; 3], [0; 3], 0, 0)),
    );
}
