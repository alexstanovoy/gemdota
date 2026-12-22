//! What an enemy did where nobody of the player's side saw it is not heard, not even once it is back
//! in sight.
use super::{duel::beside, places::Stage};
use dotaoss_proto::{
    ActionPhaseView, EventKind, PlayerView, SlotId, Ticks, UnitActionPhase, UnitKind, UnitView,
};
use gemdota2_testkit::{Expected, expect};

const LINA: u8 = 1;
/// The wire tells how long an action has run in thousandths of a tick at the normal speed.
const BEATS_PER_TICK: u32 = 1000;

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

impl Stage {
    fn row(&mut self, slot: u8) -> &mut PlayerView {
        let mut rows = self.view().players.iter_mut();
        let row = rows.find(|row| row.slot == SlotId(slot));
        row.expect("a seat on the board")
    }

    /// Lina steps into sight, so far from the hero.
    fn appear(&mut self, x: i32, y: i32) -> &mut UnitView {
        let lina = self.stand(0, self.enemy.clone(), UnitKind::Hero);
        self.row(LINA).unit = Some(lina);
        let at = beside(&self.hero, x, y);
        let lina = self.lina();
        lina.pos = at;
        lina
    }

    fn lina(&mut self) -> &mut UnitView {
        self.view().units.last_mut().expect("Lina in sight")
    }

    /// Lina is seen for a moment and then walks into the fog.
    fn vanish(&mut self) {
        self.raised([], 5);
        self.view().units.pop();
        self.row(LINA).unit = None;
        self.raised([], 30);
    }
}

#[test]
fn a_hero_that_lands_out_of_the_fog_is_not_heard_to_leave_where_it_was_last_seen() {
    let mut stage = Stage::open();
    let landed = || EventKind::Teleported {
        slot: SlotId(LINA),
        landed: true,
    };
    stage.appear(150, 150);
    stage.vanish();
    stage.appear(-300, 150);
    // The far end starts a quarter of a second late.
    let mut out_of_the_fog = stage.raised([landed()], 15);
    out_of_the_fog.retain(|name| name.starts_with("Portal."));
    stage.lina().pos = beside(&stage.hero, 150, 150);
    let in_sight = stage.raised([landed()], 15);
    expect(
        [out_of_the_fog, in_sight],
        Expected::contract(
            "the arrival alone, and both ends of a jump that was seen from its start",
            [
                owned(&["Portal.Hero_Appear"]),
                owned(&["Portal.Hero_Appear", "Portal.Hero_Disappear"]),
            ],
        ),
    );
}

#[test]
fn an_arm_raised_in_the_fog_is_not_heard_to_rise_when_it_comes_into_sight() {
    let mut stage = Stage::open();
    let heard = [12, 1].map(|ticks| {
        stage.appear(150, 150);
        stage.vanish();
        stage.appear(150, 150).action_phase = Some(ActionPhaseView {
            phase: UnitActionPhase::AttackWindup,
            elapsed: Ticks::new(ticks * BEATS_PER_TICK),
        });
        let mut raised = stage.raised([], 3);
        raised.retain(|name| name != "Hero_Lina.IdleLoop");
        stage.vanish();
        raised
    });
    expect(
        heard,
        Expected::contract(
            "nothing of a windup under way, and one that begins in sight",
            [Vec::new(), owned(&["Hero_Lina.PreAttack"])],
        ),
    );
}

#[test]
fn a_hero_that_stands_where_the_fog_lifts_does_not_sound_as_if_it_ran() {
    let mut stage = Stage::open();
    let mut loudness = || {
        stage.appear(-300, 150);
        stage.raised([], 1);
        let sounds = stage.ear.heard.iter();
        let idle = sounds.filter(|(_, sound)| sound.event == "Hero_Lina.IdleLoop");
        let gains: Vec<u32> = idle.map(|(_, sound)| sound.start.gain.peak()).collect();
        // It is seen to walk away before it goes.
        stage.lina().pos = beside(&stage.hero, 150, 150);
        stage.vanish();
        gains
    };
    let (first, again) = (loudness(), loudness());
    expect(
        (first.len(), again),
        Expected::contract("as loud as when it was first seen there", (1, first)),
    );
}
