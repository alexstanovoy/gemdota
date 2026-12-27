//! Recorded matches in which couriers and wards of both sides stand next to each other, first unhurt
//! and then struck. In one of them couriers walk, in the other they fly. Their health is counted in
//! hits.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
    attacks::{order, settle, setup, teleport},
    spells::slot_of,
    world_actors::{hero, on_map},
};
use crate::{Client, Server};
use dotaoss_proto::{Cheat, EntityId, ItemId, ItemSlot, Target, Team, UnitKind, Vec2};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_scratch::Scratch;
use std::{fs, path::Path, sync::OnceLock};

/// With what each summons, which takes a quarter of a pip a bite.
const HEROES: [(&str, &str); 2] = [("npc_dota_hero_lycan", "lycan_summon_wolves"); 2];
const SIDES: [Team; 2] = [Team::Radiant, Team::Dire];
const VIEWPORT: [u32; 2] = [1920, 1080];
/// Between the lanes of Radiant, where nothing stands and build 7029 was filmed.
const OPEN_GROUND: [i32; 2] = [-3900, -3500];
/// Where the courier and the wards of Radiant stand from there. Those of Dire stand as far on the
/// other side of the middle.
const COURIER: [i32; 2] = [-200, -150];
const WARDS: [(ItemId, [i32; 2]); 2] = [
    (ItemId::OBSERVER_WARD, [-400, 0]),
    (ItemId::SENTRY_WARD, [-200, 150]),
];
/// Where the heroes are, and their beasts while they have nothing to do: they would bite what they
/// see.
const ASIDE: [[i32; 2]; 2] = [[-6200, -5600], [6000, 5400]];
/// How far a beast stands from what it bites.
const REACH: i32 = 120;
/// Enough for couriers to fly.
const LEVELS: u8 = 24;
/// Ticks in which a ward is placed, or beasts come.
const PLACE_TICKS: u32 = 45;
const LEAD_TICKS: u32 = 8;
/// In which a beast comes to see what is around it, and too few for it to bite by itself.
const SIGHT_TICKS: u32 = 4;
/// In which a beast turns to whatever it bites and bites it.
const MOST_TICKS_A_BITE: u32 = 150;
/// How often each has been bitten when it is looked at.
const BITES: [u32; 3] = [0, 1, 7];

struct Recording {
    replay: Vec<u8>,
    /// The tick by how often all were bitten.
    shown: [u32; BITES.len()],
}

/// A moment of the match that is looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipStage {
    pub id: &'static str,
    /// Whether couriers fly.
    pub flies: bool,
    /// How many quarters are left of the two pips each has.
    pub quarters: u32,
}

const fn stage(id: &'static str, flies: bool, quarters: u32) -> PipStage {
    PipStage {
        id,
        flies,
        quarters,
    }
}

pub const PIP_STAGES: [PipStage; 6] = [
    stage("pips_walk_full", false, 8),
    stage("pips_walk_hurt", false, 7),
    stage("pips_walk_low", false, 1),
    stage("pips_fly_full", true, 8),
    stage("pips_fly_hurt", true, 7),
    stage("pips_fly_low", true, 1),
];

impl PipStage {
    /// As Radiant sees it.
    #[must_use]
    pub fn spec(self, pack: &Path) -> FrameSpec {
        let recording = recording(self.flies);
        let index = BITES.iter().position(|&bites| bites == 8 - self.quarters);
        let tick = recording.shown[index.expect("a known stage")];
        FrameSpec {
            id: self.id.to_owned(),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(recording.replay.clone()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(tick - LEAD_TICKS),
            fraction_q16: 0,
            perspective: CapturePerspective::Radiant,
            viewport: VIEWPORT,
            camera: CameraTarget::FocusPoint(on_map(OPEN_GROUND)),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        }
    }
}

/// One of the matches, as its server recorded it. The other has the same units in it.
#[must_use]
pub fn replay() -> &'static [u8] {
    &recording(true).replay
}

fn recording(flies: bool) -> &'static Recording {
    static RECORDINGS: [OnceLock<Recording>; 2] = [const { OnceLock::new() }; 2];
    RECORDINGS[usize::from(flies)].get_or_init(|| {
        let scratch = Scratch::new("pips");
        let path = scratch.join("match.drp");
        let shown = play(&path, flies);
        let replay = fs::read(&path).expect("read the recording");
        Recording { replay, shown }
    })
}

/// A place of a side by where that of Radiant is.
fn spot(side: usize, [x, y]: [i32; 2]) -> [i32; 2] {
    let to = if side == 0 { 1 } else { -1 };
    on_map([OPEN_GROUND[0] + to * x, OPEN_GROUND[1] + to * y])
}

fn at([x, y]: [i32; 2]) -> Vec2 {
    Vec2::from_ints(x, y)
}

fn wait([radiant, dire]: &mut [Client; 2], ticks: u32) -> u32 {
    for _ in 0..ticks {
        Client::step(radiant, dire);
    }
    radiant.frame().header().tick
}

fn send_away(players: &mut [Client; 2]) {
    for (side, player) in players.iter_mut().enumerate() {
        setup(player, teleport(on_map(ASIDE[side])));
    }
}

/// Has a hero place what it is given.
fn place(players: &mut [Client; 2], side: usize, item: ItemId, to: [i32; 2]) {
    setup(&mut players[side], teleport(spot(side, to)));
    setup(&mut players[side], Cheat::Item { item });
    wait(players, 4);
    let slot = {
        let view = players[side].frame().snapshot();
        let mut units = view.units.iter();
        let unit = units.find(|unit| unit.hero == Some(hero(HEROES[side].0)));
        let mut items = unit.expect("the own hero").items.iter();
        items.position(|own| own.is_some_and(|own| own.id == item))
    };
    let slot = ItemSlot::new(slot.expect("the ward in the bag") as u8).expect("item slot");
    let target = Target::Pos(at(spot(side, to)));
    order(&mut players[side], Action::Use(slot, target));
    wait(players, PLACE_TICKS);
}

/// Couriers and wards of a side near the middle, with the quarters of a pip each has left.
fn with_pips(players: &mut [Client; 2], side: usize) -> Vec<(EntityId, i32)> {
    let view = players[1 - side].frame().snapshot();
    let own = view.units.iter().filter(|unit| unit.team == SIDES[side]);
    let own = own.filter(|unit| {
        matches!(
            unit.kind,
            UnitKind::Courier | UnitKind::Ward | UnitKind::WardSentry
        )
    });
    own.filter_map(|unit| Some((unit.id, unit.hit_health?.to_int())))
        .collect()
}

/// Has a hero call beasts, which stay for a minute, and gives one of them.
fn beast(players: &mut [Client; 2], side: usize) -> EntityId {
    let (caller, slot) = {
        let mut units = players[side].frame().snapshot().units.iter();
        let caller = units.find(|unit| unit.hero == Some(hero(HEROES[side].0)));
        let caller = caller.expect("the own hero");
        (caller.id, slot_of(caller, HEROES[side].1))
    };
    command(&mut players[side], caller, Action::Cast(slot, Target::None));
    wait(players, PLACE_TICKS);
    let mut units = players[side].frame().snapshot().units.iter();
    let own = units.find(|unit| unit.team == SIDES[side] && unit.kind == UnitKind::Summon);
    own.expect("a beast that has come").id
}

/// Gives an order to another own unit than the hero.
fn command(player: &mut Client, unit: EntityId, action: Action) {
    let stamp = player.frame().presented();
    player.act(Input::Select(stamp, unit));
    order(player, action);
}

const fn come(to: [i32; 2]) -> Action {
    Action::UnitCheat {
        cheat: teleport(to),
        skip_own_hero: true,
    }
}

/// The beast of each side bites everything of the other once.
fn bite_all(players: &mut [Client; 2]) {
    for side in [0, 1] {
        let beast = beast(players, 1 - side);
        for (id, before) in with_pips(players, side) {
            bite(players, 1 - side, beast, (id, before));
            command(&mut players[1 - side], beast, come(on_map(ASIDE[1 - side])));
            command(&mut players[1 - side], beast, Action::Stop);
        }
    }
}

fn bite(players: &mut [Client; 2], side: usize, beast: EntityId, (id, before): (EntityId, i32)) {
    let [x, y] = {
        let view = players[side].frame().snapshot();
        let at = view.unit(id).expect("whoever is to be bitten").pos;
        [at.x.to_int(), at.y.to_int()]
    };
    command(&mut players[side], beast, come([x, y - REACH]));
    // Only what is on the screen by then can be aimed at.
    wait(players, SIGHT_TICKS);
    command(&mut players[side], beast, Action::Attack(Target::Unit(id)));
    for _ in 0..MOST_TICKS_A_BITE {
        wait(players, 1);
        let left = with_pips(players, 1 - side);
        let left = left.iter().find(|(own, _)| *own == id);
        if left.expect("one that outlives a bite").1 < before {
            return;
        }
    }
    panic!("{id:?} is never bitten");
}

/// Brings the couriers to the middle, where they stay.
fn call_couriers(players: &mut [Client; 2]) {
    for (side, player) in players.iter_mut().enumerate() {
        let mut units = player.frame().snapshot().units.iter();
        let own = units.find(|unit| unit.kind == UnitKind::Courier && unit.team == SIDES[side]);
        let courier = own.expect("an own courier").id;
        command(player, courier, come(spot(side, COURIER)));
    }
    wait(players, LEAD_TICKS);
}

/// The recording is whole once the server is gone.
fn play(path: &Path, flies: bool) -> [u32; BITES.len()] {
    let server = Server::same_heroes_recording(path.to_path_buf());
    let mut players = server.playing(HEROES.map(|(own, _)| hero(own)));
    setup(&mut players[0], Cheat::StartGame);
    setup(&mut players[0], Cheat::CreepSpawning { on: false });
    for player in &mut players {
        setup(player, Cheat::Wtf { on: true });
        if flies {
            setup(player, Cheat::Levels { count: LEVELS });
        }
    }
    let [radiant, dire] = &mut players;
    settle(radiant, dire);
    for (player, (own, summons)) in players.iter_mut().zip(HEROES) {
        let slot = {
            let mut units = player.frame().snapshot().units.iter();
            let caller = units.find(|unit| unit.hero == Some(hero(own)));
            slot_of(caller.expect("the own hero"), summons)
        };
        setup(
            player,
            Cheat::LearnAbility {
                slot: dotaoss_proto::AbilityListIndex::new(slot.index()).expect("ability index"),
            },
        );
    }
    for side in [0, 1] {
        for (item, to) in WARDS {
            place(&mut players, side, item, to);
        }
    }
    send_away(&mut players);
    call_couriers(&mut players);
    let mut bitten = 0;
    let shown = BITES.map(|bites| {
        while bitten < bites {
            bite_all(&mut players);
            bitten += 1;
        }
        wait(&mut players, 2 * LEAD_TICKS)
    });
    let [radiant, dire] = &mut players;
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    shown
}
