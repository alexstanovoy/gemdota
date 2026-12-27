//! What an enemy did where nobody of the player's side saw it is not heard, not even once it is back
//! in sight. What both sides are told all the same, a fall or a return, counts like any other.
use super::{
    SPEECH, calls,
    duel::{beside, first_row},
    places::{Stage, killed},
};
use dotaoss_proto::{
    ActionPhase, Beat, DeathPose, EntityId, EventKind, HeroId, PlayerView, SlotId, Team,
    TeleportView, Ticks, UnitActionView, UnitKind, UnitView,
};
use gemdota2_testkit::{Expected, expect};

const PLAYER: u8 = 0;
const LINA: u8 = 1;
const AXE: u8 = 2;
/// The wire tells how long an action has run in thousandths of a tick at the normal speed.
const BEATS_PER_TICK: u32 = 1000;

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

impl Stage {
    fn row(&mut self, slot: u8) -> &mut PlayerView {
        let mut rows = self.view().players.iter_mut();
        let row = rows.find(|row| row.slot == SlotId::new(slot).expect("valid slot"));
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

    /// Give Lina's side another hero, which nobody of the player's side has seen.
    fn call_up_axe(&mut self) {
        let row = PlayerView {
            slot: SlotId::new(AXE).expect("valid slot"),
            hero: HeroId::AXE,
            ..self.row(LINA).clone()
        };
        self.view().players.push(row);
        self.raised([], 1);
    }

    /// The board after the hero of `loser` fell to that of `winner`.
    fn count(&mut self, winner: u8, loser: u8) {
        let row = self.row(loser);
        // A side is told more of its own fallen than of the other's.
        let down = first_row(|down| down.team == row.team && !down.respawn_left.is_zero());
        *row = PlayerView {
            slot: row.slot,
            hero: row.hero,
            kills: row.kills,
            deaths: row.deaths + 1,
            ..down
        };
        self.row(winner).kills += 1;
    }

    /// The last unit on stage falls to the hero in plain sight.
    fn slay(&mut self) -> [EventKind; 1] {
        let body = self.view().units.pop().expect("a unit on stage");
        let mut died = killed(body.id, self.hero.id);
        if let EventKind::Died { pose, .. } = &mut died {
            *pose = Some(DeathPose {
                at: body.pos,
                facing: body.facing,
            });
        }
        [died]
    }

    /// What the announcer called and what heroes said in the last while.
    fn said(&self) -> (Vec<String>, Vec<String>) {
        let called = calls(&self.ear.heard).into_iter().map(str::to_owned);
        let spoken = self.ear.heard.iter();
        let spoken = spoken.filter(|(_, sound)| sound.key.role == SPEECH);
        // Which of its lines a hero takes is the rules' own business.
        let lines = spoken.map(|(_, sound)| {
            let line = sound.event.trim_end_matches(|c: char| c.is_ascii_digit());
            line.trim_end_matches('_').to_owned()
        });
        (called.collect(), lines.collect())
    }
}

#[test]
fn a_hero_that_lands_out_of_the_fog_is_not_heard_to_leave_where_it_was_last_seen() {
    let mut stage = Stage::open();
    let landed = || EventKind::Teleported {
        slot: SlotId::new(LINA).expect("valid slot"),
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
fn a_scroll_of_the_enemy_is_heard_wherever_its_far_end_is_told() {
    let mut stage = Stage::open();
    let scroll = TeleportView {
        slot: SlotId::new(LINA).expect("valid slot"),
        team: Team::Dire,
        building: stage.tower,
        destination: beside(&stage.hero, 150, 150),
        ticks_left: Ticks::new(90),
        ticks_total: Ticks::new(90),
    };
    // The side sees that ground by a spell, and nobody of its own looks there.
    for unit in &mut stage.view().units {
        unit.set_vision_radius(None);
    }
    stage.raised([], 5);
    stage.view().teleports.push(scroll);
    let told = stage.raised([], 10);
    stage.view().teleports.clear();
    expect(
        [told, stage.raised([], 10)],
        Expected::contract(
            "the far end alone while it is told, and nothing after",
            [owned(&["Portal.Loop_Appear"]), Vec::new()],
        ),
    );
}

#[test]
fn an_arm_raised_in_the_fog_is_not_heard_to_rise_when_it_comes_into_sight() {
    let mut stage = Stage::open();
    let heard = [12_u32, 1].map(|ticks| {
        stage.appear(150, 150);
        stage.vanish();
        let next_tick = stage.view().tick.index() + 1;
        let phase_zero = Beat::new(
            (u64::from(next_tick) * Beat::PER_TICK)
                .saturating_sub(u64::from(ticks) * u64::from(BEATS_PER_TICK)),
        );
        stage.appear(150, 150).action = Some(UnitActionView {
            began: dotaoss_proto::Tick::new(next_tick),
            phase: ActionPhase::AttackWindup,
            inflictor: None,
            phase_zero,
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

#[test]
fn a_hero_that_returned_unseen_says_nothing_where_its_body_lay() {
    let mut heard = Vec::new();
    for back in ["never", "bought", "raised"] {
        let mut stage = Stage::open();
        let lina = stage.appear(150, 150).id;
        stage.raised([], 5);
        let fall = stage.slay();
        stage.count(PLAYER, LINA);
        stage.raised(fall, 90);
        if back != "never" {
            stage.row(LINA).respawn_left = Ticks::ZERO;
        }
        let paid = EventKind::BoughtBack {
            slot: SlotId::new(LINA).expect("valid slot"),
        };
        stage.raised((back == "bought").then_some(paid), 30);
        // A spell she left behind takes the player's hero.
        let hero = stage.hero.id;
        stage.view().units.retain(|unit| unit.id != hero);
        stage.count(LINA, PLAYER);
        stage.raised([killed(hero, lina)], 60);
        let (_, mut lines) = stage.said();
        lines.retain(|line| line.starts_with("lina_"));
        heard.push((back, lines));
    }
    expect(
        heard,
        Expected::contract(
            "a boast from the body while it lies there, and none once its hero stands elsewhere",
            vec![
                ("never", owned(&["lina_lina_kill"])),
                ("bought", Vec::new()),
                ("raised", Vec::new()),
            ],
        ),
    );
}

#[test]
fn a_run_of_kills_on_a_hero_never_seen_is_called_as_it_grows() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let (mut called, mut boasts) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        stage.count(PLAYER, LINA);
        stage.raised([killed(EntityId::side(1000), hero)], 80);
        let (calls, lines) = stage.said();
        called.extend(calls);
        boasts.extend(lines);
        boasts.dedup();
        stage.row(LINA).respawn_left = Ticks::ZERO;
        stage.raised([], 10);
    }
    expect(
        (called, boasts),
        Expected::contract(
            "first blood, then each kill by the longest run it makes, and what is said of a kill",
            (
                owned(&[
                    "1stblood",
                    "kill_double",
                    "kill_triple",
                    "kill_ultra",
                    "kill_rampage",
                ]),
                owned(&["nevermore_nev_firstblood", "nevermore_nev_kill"]),
            ),
        ),
    );
}

#[test]
fn each_hero_that_falls_in_the_fog_is_called_once_whatever_falls_with_it() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    stage.call_up_axe();
    let [creep, first, second] = [1000, 1001, 1002].map(EntityId::side);
    // Nobody is credited with a hero for the fall of a creep.
    let mut fell = killed(creep, hero);
    if let EventKind::Died { credited_hero, .. } = &mut fell {
        *credited_hero = None;
    }
    stage.raised([fell.clone()], 80);
    let alone = stage.said().0;
    stage.count(PLAYER, LINA);
    stage.count(PLAYER, AXE);
    stage.raised([fell, killed(first, hero), killed(second, hero)], 150);
    expect(
        [alone, stage.said().0],
        Expected::contract(
            "nothing for a creep, and two heroes that fell with another one as two kills",
            [Vec::new(), owned(&["1stblood", "kill_double"])],
        ),
    );
}

#[test]
fn a_killer_in_the_fog_is_credited_even_as_the_player_kills_somebody_else() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let [lina, axe] = [1000, 1001].map(EntityId::side);
    stage.call_up_axe();
    let standing = stage.view().units.clone();
    let mut called = Vec::new();
    for _ in 0..3 {
        // The player falls to Lina while a spell of theirs takes a third hero.
        stage.view().units.retain(|unit| unit.id != hero);
        stage.count(LINA, PLAYER);
        stage.count(PLAYER, AXE);
        stage.raised([killed(hero, lina), killed(axe, hero)], 80);
        called.extend(stage.said().0);
        stage.view().units = standing.clone();
        let row = stage.row(PLAYER);
        row.respawn_left = Ticks::ZERO;
        row.set_kit(None);
        stage.row(AXE).respawn_left = Ticks::ZERO;
        stage.raised([], 10);
    }
    expect(
        called,
        Expected::contract(
            "first blood, and Lina's second and third kill in a row",
            owned(&["1stblood", "kill_double", "kill_triple"]),
        ),
    );
}

#[test]
fn a_hero_that_falls_among_its_images_is_called_and_an_image_is_not() {
    let mut stage = Stage::open();
    // The server does not say which of them holds the seat, nor that the other is an image.
    for index in 0..2 {
        stage.stand(index, stage.enemy.clone(), UnitKind::Hero);
    }
    stage.raised([], 5);
    let mut heard = Vec::new();
    for real in [false, true] {
        if real {
            stage.count(PLAYER, LINA);
        }
        let mut fall = stage.slay();
        if let EventKind::Died { credited_hero, .. } = &mut fall[0]
            && !real
        {
            *credited_hero = None;
        }
        let raised = stage.raised(fall, 80);
        let burst = raised.iter().any(|name| name == "General.Illusion.Destroy");
        heard.push((burst, stage.said().0));
    }
    expect(
        heard,
        Expected::contract(
            "an image bursts in silence, and the hero falls to first blood",
            vec![(true, Vec::new()), (false, owned(&["1stblood"]))],
        ),
    );
}
