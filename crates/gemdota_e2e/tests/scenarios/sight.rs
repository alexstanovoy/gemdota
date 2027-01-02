//! What a side sees of the map on its client, beside what the simulator lets it see.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    hud_match::pack_of,
    looks::hold,
};
use dotaoss_core::{Catalogue, DOTA_ID, rules_for};
use dotaoss_proto::{
    AbilitySlot, Cheat, EntityId, EventKind, Fixed, Order, Pick, RulePreset, SlotId, Target, Team,
    TickMode, UnitView, Vec2, WorldView,
};
use dotaoss_world::{
    DraftSetup, Match, MatchCommand, MatchSecrets, MatchSetup, Sandbox, Side, chat::SeatChat,
};
use gemdota_client::fog::FogGrid;
use gemdota_engine::api::{
    ClientApp, Clock, Control, Duration, Input, Instant, Perspective, Tick, TickRate,
    collect_perspective_sight,
};
use gemdota_feed::{
    Match as Playback,
    synthetic::{SyntheticSession, ingest_tick, start_live_seat},
};
use gemdota_testkit::{
    Expected, Manual,
    capture::{
        CaptureBackend, FrameCapture, FrameSpec, WebHarness,
        lights::{LIGHT_STAGES, LightStage},
        save_capture_pair,
        transitions::begin_at,
    },
    expect,
};
use std::path::Path;

/// A place without anybody of the caster's side.
const DARK: [i32; 2] = [1500, 2600];
/// As far around the dark place as is looked at, and in how many cells.
const REACH: i32 = 1100;
const CELLS: i32 = 110;
/// Ticks the fog takes to turn, and some more.
const TURNS: u8 = 12;

#[derive(Clone, Copy, Debug)]
enum Aim {
    Spot,
    Foe,
    Nothing,
    /// At nothing, and it strikes a foe at the dark place.
    Struck,
}

/// A spell cast at the dark place by who stands so far to the west of it.
struct Spell {
    hero: &'static str,
    key: &'static str,
    /// What is cast before, by its slots.
    first: &'static [&'static str],
    aim: Aim,
    stands: i32,
    /// How many cells may stay dark that the simulator lights, for the match does not tell of what
    /// lights them.
    untold: usize,
    /// How many may be lit that it leaves dark, for it differs from the game there.
    beyond: usize,
}

const fn spell(hero: &'static str, key: &'static str, aim: Aim, stands: i32) -> Spell {
    Spell {
        hero,
        key,
        first: &[],
        aim,
        stands,
        untold: 0,
        beyond: 0,
    }
}

const fn untold(untold: usize, spell: Spell) -> Spell {
    Spell { untold, ..spell }
}

const SPELLS: [Spell; 31] = [
    // The game keeps the place in sight for a while after the blast.
    Spell {
        first: &[
            "invoker_exort",
            "invoker_exort",
            "invoker_exort",
            "invoker_invoke",
        ],
        beyond: 400,
        ..spell(
            "npc_dota_hero_invoker",
            "invoker_sun_strike",
            Aim::Spot,
            9000,
        )
    },
    // The flare lands between two ticks.
    untold(
        40,
        spell(
            "npc_dota_hero_rattletrap",
            "rattletrap_rocket_flare",
            Aim::Spot,
            9000,
        ),
    ),
    spell("npc_dota_hero_zuus", "zuus_lightning_bolt", Aim::Spot, 800),
    // Nothing about these tells that they see.
    untold(
        600,
        spell("npc_dota_hero_sniper", "sniper_shrapnel", Aim::Spot, 1700),
    ),
    untold(
        50,
        spell("npc_dota_hero_kunkka", "kunkka_torrent", Aim::Spot, 1200),
    ),
    untold(
        1100,
        spell(
            "npc_dota_hero_bloodseeker",
            "bloodseeker_blood_bath",
            Aim::Spot,
            900,
        ),
    ),
    // The dome sees over trees and high ground, which nothing tells.
    untold(
        600,
        spell(
            "npc_dota_hero_faceless_void",
            "faceless_void_chronosphere",
            Aim::Spot,
            500,
        ),
    ),
    // The match does not tell where these are on their way.
    untold(
        2400,
        spell(
            "npc_dota_hero_ancient_apparition",
            "ancient_apparition_ice_blast",
            Aim::Spot,
            4000,
        ),
    ),
    untold(
        3500,
        spell(
            "npc_dota_hero_keeper_of_the_light",
            "keeper_of_the_light_illuminate",
            Aim::Spot,
            1500,
        ),
    ),
    untold(
        1650,
        spell(
            "npc_dota_hero_elder_titan",
            "elder_titan_earth_splitter",
            Aim::Spot,
            2300,
        ),
    ),
    // It lights the ground a moment later than it is told of.
    untold(
        70,
        spell(
            "npc_dota_hero_ancient_apparition",
            "ancient_apparition_ice_vortex",
            Aim::Spot,
            1100,
        ),
    ),
    untold(
        5,
        spell("npc_dota_hero_puck", "puck_illusory_orb", Aim::Spot, 1500),
    ),
    untold(
        2300,
        spell("npc_dota_hero_enigma", "enigma_black_hole", Aim::Spot, 400),
    ),
    // The simulator lights where it lands, and not the way there.
    Spell {
        untold: 1300,
        beyond: 300,
        ..spell("npc_dota_hero_lich", "lich_chain_frost", Aim::Foe, 700)
    },
    untold(
        900,
        spell(
            "npc_dota_hero_spectre",
            "spectre_spectral_dagger",
            Aim::Spot,
            1500,
        ),
    ),
    untold(
        450,
        spell(
            "npc_dota_hero_grimstroke",
            "grimstroke_dark_artistry",
            Aim::Spot,
            1000,
        ),
    ),
    spell(
        "npc_dota_hero_crystal_maiden",
        "crystal_maiden_crystal_nova",
        Aim::Spot,
        650,
    ),
    spell("npc_dota_hero_furion", "furion_sprout", Aim::Spot, 600),
    spell(
        "npc_dota_hero_arc_warden",
        "arc_warden_spark_wraith",
        Aim::Spot,
        1900,
    ),
    spell(
        "npc_dota_hero_vengefulspirit",
        "vengefulspirit_wave_of_terror",
        Aim::Spot,
        1300,
    ),
    spell("npc_dota_hero_mirana", "mirana_arrow", Aim::Spot, 2800),
    spell(
        "npc_dota_hero_windrunner",
        "windrunner_powershot",
        Aim::Spot,
        2400,
    ),
    spell(
        "npc_dota_hero_disruptor",
        "disruptor_static_storm",
        Aim::Spot,
        700,
    ),
    spell(
        "npc_dota_hero_skywrath_mage",
        "skywrath_mage_mystic_flare",
        Aim::Spot,
        1100,
    ),
    spell(
        "npc_dota_hero_alchemist",
        "alchemist_acid_spray",
        Aim::Spot,
        800,
    ),
    spell("npc_dota_hero_jakiro", "jakiro_macropyre", Aim::Spot, 1300),
    spell(
        "npc_dota_hero_skywrath_mage",
        "skywrath_mage_arcane_bolt",
        Aim::Foe,
        400,
    ),
    spell("npc_dota_hero_sven", "sven_storm_bolt", Aim::Foe, 500),
    spell("npc_dota_hero_zuus", "zuus_heavenly_jump", Aim::Nothing, 0),
    // It strikes far from who casts it, and there is what it lights.
    spell(
        "npc_dota_hero_zuus",
        "zuus_thundergods_wrath",
        Aim::Struck,
        2500,
    ),
    spell("npc_dota_hero_pudge", "pudge_meat_hook", Aim::Spot, 1200),
];

/// Two heroes on a map of their own, and what the first one's client has of it.
struct Night {
    game: Match,
    app: ClientApp<SyntheticSession>,
    now: Instant,
    fog: FogGrid,
    seqs: [u32; 2],
    /// Where the caster comes from.
    home: Vec2,
}

fn bounds() -> [f32; 4] {
    let [x, y] = DARK.map(|at| (at - REACH) as f32);
    let side = (2 * REACH) as f32;
    [x, y, side, side]
}

fn at([x, y]: [i32; 2]) -> Vec2 {
    Vec2::from_ints(x, y)
}

impl Night {
    fn new(caster: &str) -> Self {
        let sides = [Team::Radiant, Team::Dire];
        let heroes = [caster, "npc_dota_hero_lion"];
        let picks = (0..)
            .zip(sides)
            .zip(heroes)
            .map(|((slot, team), hero)| Pick {
                slot: SlotId::new(slot).expect("valid slot"),
                team,
                hero: dotaoss_core::hero_by_key(hero).expect("a stock hero"),
            });
        let setup = MatchSetup {
            map: DOTA_ID,
            rules: rules_for(DOTA_ID, RulePreset::Default),
            mode: TickMode::Lockstep,
            ack_timeout_ticks: 150,
            draft: DraftSetup::Fixed(picks.collect()),
            delays: Vec::new(),
            starting_gold_lost: Vec::new(),
            neutral_items: false,
            catalogue: Catalogue::FULL,
            sandbox: Some(Sandbox {
                cheats: true,
                ..Sandbox::default()
            }),
            chat: SeatChat::Pings,
            disconnect_grace_ticks: None,
        };
        use dotaoss_world::MatchKits as _;
        let game = Match::new(&setup, &MatchSecrets::from_seed(7)).expect("start a match");
        let now = Clock::new(Manual::default()).now().expect("a time");
        let mut night = Self {
            game,
            app: start_live_seat(TickRate::DOTA, Team::Radiant, 0, now),
            now,
            fog: FogGrid::new(CELLS as u32),
            seqs: [0; 2],
            home: Vec2::ZERO,
        };
        night.step();
        night.home = night.hero(Side::Radiant).pos;
        for cheat in [
            Cheat::StartGame,
            Cheat::CreepSpawning { on: false },
            Cheat::TimeOfDay { night: true },
            Cheat::Levels { count: 24 },
            Cheat::Wtf { on: true },
        ] {
            night.cheat(0, cheat);
        }
        // For the foe to outlive the towers that see it.
        night.cheat(1, Cheat::Levels { count: 24 });
        night.wait(3);
        night
    }

    fn try_submit(&mut self, seat: u8, command: MatchCommand) -> bool {
        let seq = &mut self.seqs[usize::from(seat)];
        *seq += 1;
        let tick = self.game.tick();
        let taken = self.game.submit(
            SlotId::new(seat).expect("valid slot"),
            *seq,
            Some(tick),
            command,
        );
        taken.is_ok()
    }

    fn submit(&mut self, seat: u8, command: MatchCommand) {
        let is_taken = self.try_submit(seat, command.clone());
        expect(
            is_taken.then_some(()),
            Expected::contract("an order that is taken", Some(())),
        );
    }

    /// Puts a hero on open ground so far from a place, to the west of it if it is open there.
    fn put(&mut self, seat: u8, from: Vec2, away: i32) {
        let from = [from.x, from.y].map(Fixed::to_int);
        const AROUND: [[i32; 2]; 8] = [
            [-10, 0],
            [-7, 7],
            [-7, -7],
            [0, 10],
            [0, -10],
            [7, 7],
            [7, -7],
            [10, 0],
        ];
        let found = AROUND.into_iter().any(|[dx, dy]| {
            let at = Vec2::from_ints(from[0] + dx * away / 10, from[1] + dy * away / 10);
            // Only so many orders are taken in a tick.
            self.step();
            let cheat = Cheat::Teleport { at };
            self.try_submit(seat, MatchCommand::Cheat { unit: None, cheat })
        });
        expect(
            found,
            Expected::contract("open ground so far from there", true),
        );
    }

    fn cheat(&mut self, seat: u8, cheat: Cheat) {
        self.submit(seat, MatchCommand::Cheat { unit: None, cheat });
    }

    fn view(&mut self, side: Side) -> &WorldView {
        &self.game.side(side).view
    }

    fn hero(&mut self, side: Side) -> UnitView {
        let view = self.view(side);
        let team = view.viewer;
        let own = view.players.iter().find(|player| Some(player.team) == team);
        let own: EntityId = own.and_then(|player| player.unit).expect("a hero");
        view.unit(own).expect("a hero that is there").clone()
    }

    /// The hero of the other side by the name it has for the caster's, which is not the one its own
    /// side has for it.
    fn foe(&mut self) -> EntityId {
        let mut units = self.view(Side::Radiant).units.iter();
        let foe = units.find(|unit| unit.team == Team::Dire && unit.hero.is_some());
        foe.expect("the foe in sight").id
    }

    fn slot(&mut self, key: &str) -> u8 {
        let hero = self.hero(Side::Radiant);
        let mut abilities = hero.abilities.iter();
        let slot = abilities.position(|own| own.id.key() == Some(key));
        slot.unwrap_or_else(|| panic!("the hero has no {key}")) as u8
    }

    /// Goes on by a tick, which the client is told of, and tells what happened in it.
    fn step(&mut self) -> Vec<EventKind> {
        let _ = self.game.step();
        self.now = self
            .now
            .after(Duration::from_nanos(33_333_334))
            .expect("a later time");
        let told = self.game.side(Side::Radiant);
        let (view, events) = (told.view.clone(), told.events.clone());
        ingest_tick(&mut self.app, self.now, view, events.clone(), |_| {}).expect("take in a tick");
        let shown = self.app.sample(self.now).expect("a match in view");
        self.fog.update(Some(&shown), Some(bounds()));
        events
    }

    fn wait(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.step();
        }
    }

    fn cast(&mut self, key: &str, aim: Target) {
        let slot = AbilitySlot::new(self.slot(key)).expect("valid slot");
        let order = Order::Cast { slot, target: aim };
        self.submit(
            0,
            MatchCommand::Unit {
                unit: None,
                order,
                queue: dotaoss_proto::QueueMode::Now,
            },
        );
    }

    /// The cells the simulator lights, and those the client does.
    fn lit(&self) -> [Vec<bool>; 2] {
        let sight = self.game.sight();
        let [left, bottom] = DARK.map(|at| at - REACH);
        let step = 2 * REACH / CELLS;
        let cells = (0..CELLS * CELLS).map(|cell| {
            let [x, y] = [cell % CELLS, cell / CELLS];
            [left + step * x + step / 2, bottom + step * y + step / 2]
        });
        let cells: Vec<_> = cells.collect();
        let told = |&[x, y]: &[i32; 2]| self.fog.shows(bounds(), [x as f32, y as f32]);
        [
            cells
                .iter()
                .map(|&place| sight.lit(Team::Radiant, at(place)))
                .collect(),
            cells.iter().map(told).collect(),
        ]
    }
}

/// Whether everything within two cells of one is as it is.
fn is_inside(lit: &[bool], cell: usize) -> bool {
    let [x, y] = [cell as i32 % CELLS, cell as i32 / CELLS];
    let around = (-2..=2).flat_map(|dy| (-2..=2).map(move |dx| [x + dx, y + dy]));
    let around = around.filter(|place| place.iter().all(|at| (0..CELLS).contains(at)));
    around
        .into_iter()
        .all(|[x, y]| lit[(y * CELLS + x) as usize] == lit[cell])
}

/// How many cells the simulator lights at most, how many of those stay dark on the client, and how
/// many others it lights.
fn try_out(spell: &Spell) -> [usize; 3] {
    let mut night = Night::new(spell.hero);
    let slots: Vec<_> = spell.first.iter().chain([&spell.key]).copied().collect();
    for key in slots.iter().take(if spell.first.is_empty() {
        1
    } else {
        slots.len() - 1
    }) {
        for _ in 0..7 {
            let cheat = Cheat::LearnAbility {
                slot: dotaoss_proto::AbilityListIndex::new(night.slot(key))
                    .expect("ability list index"),
            };
            // One that is fully learned is refused.
            night.try_submit(0, MatchCommand::Cheat { unit: None, cheat });
        }
    }
    night.wait(2);
    if matches!(spell.aim, Aim::Foe | Aim::Struck) {
        night.put(1, at(DARK), 0);
        night.wait(2);
    }
    for key in spell.first {
        night.cast(key, Target::None);
        night.wait(3);
    }
    if spell.stands < 6000 {
        let from = match spell.aim {
            Aim::Foe => night.hero(Side::Dire).pos,
            _ => at(DARK),
        };
        night.put(0, from, spell.stands);
    }
    night.wait(8);
    let aim = match spell.aim {
        Aim::Nothing | Aim::Struck => Target::None,
        Aim::Spot => Target::Pos(at(DARK)),
        Aim::Foe => Target::Unit(night.foe()),
    };
    night.cast(spell.key, aim);
    let ability = dotaoss_proto::AbilityId::from_key(spell.key);
    let mut left = None;
    let [mut most, mut missing, mut extra] = [0; 3];
    let mut wrong = vec![0_u8; (CELLS * CELLS) as usize];
    for tick in 0..30 * 14 {
        let events = night.step();
        let is_cast = |event: &EventKind| matches!(event, EventKind::AbilityCast { ability: cast, .. } if Some(*cast) == ability);
        if left.is_none() && events.iter().any(is_cast) {
            left = Some(tick);
            let at = night.home;
            night.cheat(0, Cheat::Teleport { at });
        }
        if left.is_none_or(|left| tick < left + 2) {
            continue;
        }
        let [lit, told] = night.lit();
        most = most.max(lit.iter().filter(|lit| **lit).count());
        for (cell, wrong) in wrong.iter_mut().enumerate() {
            let is_wrong = lit[cell] != told[cell] && is_inside(&lit, cell);
            *wrong = if is_wrong { wrong.saturating_add(1) } else { 0 };
            if *wrong == TURNS {
                missing += usize::from(lit[cell]);
                extra += usize::from(!lit[cell]);
            }
        }
    }
    expect(
        (spell.key, left.is_some()),
        Expected::contract("a spell that is cast", (spell.key, true)),
    );
    [most, missing, extra]
}

/// So many spells are tried at a time.
const TRIED_AT_ONCE: usize = 13;

#[test]
fn what_spells_light_up_is_lit() {
    let tried: Vec<_> = SPELLS
        .chunks(TRIED_AT_ONCE)
        .flat_map(|spells| {
            std::thread::scope(|scope| {
                let trials = spells.iter().map(|spell| scope.spawn(|| try_out(spell)));
                let trials: Vec<_> = trials.collect();
                let done = trials
                    .into_iter()
                    .map(|trial| trial.join().expect("a trial"));
                done.collect::<Vec<_>>()
            })
        })
        .collect();
    for (spell, [lit, missing, extra]) in SPELLS.iter().zip(tried) {
        let is_told = lit > 0 && missing <= spell.untold && extra <= spell.beyond;
        expect(
            (spell.key, [lit, missing, extra], is_told),
            Expected::contract(
                "no more cells dark or lit than nothing tells of",
                (spell.key, [lit, missing, extra], true),
            ),
        );
    }
}

/// How bright a place is around the middle of the view, in rings of 60 pixels.
fn rings(frame: &FrameCapture) -> Vec<f64> {
    const RING: f64 = 60.0;
    let [width, height] = [frame.image.width, frame.image.height].map(f64::from);
    let mut rings = vec![Vec::new(); 13];
    for (index, pixel) in frame.rgba8.as_chunks::<4>().0.iter().enumerate() {
        let [x, y] = [index as f64 % width, (index as f64 / width).floor()];
        // The panels are below that.
        if y >= 800.0 {
            break;
        }
        let ring = (x - width / 2.0).hypot(y - height / 2.0) / RING;
        if let Some(ring) = rings.get_mut(ring as usize) {
            let [r, g, b] = [0, 1, 2].map(|part| (f64::from(pixel[part]) / 255.0).powf(2.2));
            ring.push(0.2126 * r + 0.7152 * g + 0.0722 * b);
        }
    }
    let middle = |mut ring: Vec<f64>| {
        ring.sort_by(f64::total_cmp);
        ring[ring.len() / 2]
    };
    rings.into_iter().map(middle).collect()
}

/// How many times as bright build 7029 makes a place in the dark as it was before, ring by ring, at the
/// very moment ours is looked at, and how far off that we may be. The shadows of clouds drift over it by
/// night, for which a ring of one take is up to a fifth darker than of another.
fn light_of_the_game(stage: &LightStage) -> ([f64; 9], std::ops::Range<f64>) {
    match stage.key {
        "invoker_sun_strike" => (
            [2.10, 1.92, 2.68, 2.63, 1.96, 1.57, 1.33, 1.10, 0.99],
            0.85..1.35,
        ),
        _ => (
            [4.40, 4.57, 4.55, 4.47, 3.83, 3.08, 1.95, 1.52, 1.32],
            0.85..1.2,
        ),
    }
}

/// The frames of each stage before and while it is lit, as `capture` draws them.
fn expect_the_light_of_the_game(capture: impl Fn(&[FrameSpec]) -> Vec<FrameCapture>) {
    let native = native_harness();
    for (stage, recording) in LIGHT_STAGES.iter().zip(LightStage::recordings()) {
        let pack = pack_of(native, stage.key, &recording.replay);
        let frames = capture(&stage.specs(recording, &pack));
        let [before, lit] = [0, 1].map(|index| rings(&frames[index]));
        let times: Vec<_> = lit
            .iter()
            .zip(before)
            .map(|(lit, before)| lit / before)
            .collect();
        let (game, near) = light_of_the_game(stage);
        let shares: Vec<_> = times
            .iter()
            .zip(game)
            .map(|(own, game)| own / game)
            .collect();
        hold(
            "as bright as in the game, ring by ring",
            shares.iter().all(|share| near.contains(share)),
            (stage.key, format!("{shares:.2?} of {game:?}")),
        );
        hold(
            "nothing is lit far from it",
            times[10..].iter().all(|times| (0.85..1.15).contains(times)),
            (stage.key, format!("{times:.2?}")),
        );
    }
}

#[test]
fn what_is_struck_in_the_dark_is_as_bright_as_in_the_game() {
    let native = native_harness();
    expect_the_light_of_the_game(|specs| {
        let _gpu = super::gpu_permit();
        let frames = native.capture_batch(specs).expect("capture the light");
        if let Some(out) = capture_out_dir() {
            for (spec, frame) in specs.iter().zip(&frames) {
                save_capture_pair(&out.join("single"), &spec.id, frame).expect("write the picture");
            }
        }
        frames
    });
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn what_is_struck_in_the_dark_is_as_bright_as_in_the_game_in_the_browser() {
        expect_the_light_of_the_game(|specs| {
            let _gpu = super::super::gpu_permit();
            let web = WebHarness::discover().expect("Chromium WebGPU harness");
            let frames = web.capture_batch(specs);
            frames.expect("capture the light in the browser")
        });
    }
}

/// What flies has another number for each side, and none of it has landed because of that.
#[test]
fn nothing_is_lit_where_a_missile_flew_as_the_eyes_changed() {
    const FLOWN: u32 = 60;
    let which = LIGHT_STAGES
        .iter()
        .position(|stage| stage.key == "rattletrap_rocket_flare");
    let which = which.expect("the flare");
    let recording = &LightStage::recordings()[which];
    let [before, _] = LIGHT_STAGES[which].specs(recording, Path::new(""));
    let at = |millis: u64| {
        let nanos = millis * 1_000_000;
        Clock::new(Manual { nanos }).now().expect("a time")
    };
    let radiant = Perspective::Team(Team::Radiant);
    // Other eyes see it again from its last whole picture on, after which no light goes out so soon.
    let replay = begin_at(&recording.replay, before.tick + FLOWN - 10);
    let mut feed = Playback::recording(replay, at(0), radiant).expect("a replay");
    let mut millis = 0;
    let mut tell = |feed: &mut Playback, input| {
        millis += 1;
        feed.input_with(at(millis), input, |_| {})
            .expect("a control");
        // The flare goes on for a while in between.
        for _ in 0..10 {
            millis += 33;
            feed.advance(at(millis), |_| {}).expect("play on");
        }
        let shown = feed.snapshot(at(millis));
        let frame = shown.frame.expect("a match");
        let missiles = frame.projectiles().iter().map(|missile| missile.pos);
        let own: Vec<_> = frame
            .units()
            .map(|unit| unit.observation().pos)
            .chain(missiles)
            .collect();
        let circles = collect_perspective_sight(&frame, frame.perspective());
        let alone = circles
            .iter()
            .filter(|circle| !own.contains(&circle.pos))
            .count();
        (frame.projectiles().is_empty(), alone)
    };
    let start = Control::Seek(Tick::new(before.tick + FLOWN));
    let flying = tell(&mut feed, Input::Transport(start));
    let looks = [
        Perspective::Spectator,
        radiant,
        Perspective::Team(Team::Dire),
        Perspective::Spectator,
    ];
    let looks = looks.map(|eyes| tell(&mut feed, Input::Perspective(eyes)).1);
    expect(
        (flying, looks),
        Expected::contract(
            "missiles on their way, and nothing lit where none is",
            ((false, 0), [0; 4]),
        ),
    );
}

/// Ground that nobody sees any more sinks into the fog by degrees, and comes back with the hero.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn ground_fades_into_the_fog_when_the_hero_leaves() {
    use dotaoss_proto::HeroId;
    use gemdota_engine::api::Action;

    let mut stage = super::bodies::stage::Stage::demo(HeroId::AXE);
    let [here, away] = [stage.spot([0, 0]), stage.spot([300, -2900])];
    let world_light = |stage: &super::bodies::stage::Stage| -> f64 {
        let [width, height] = stage.screen.size.map(|side| side as usize);
        let box_part = [width / 6, height / 12, width * 5 / 6, height * 43 / 60];
        let pixels = stage.screen.colours(box_part);
        let sum: u64 = pixels
            .iter()
            .map(|&[r, g, b]| u64::from(r) + u64::from(g) + u64::from(b))
            .sum();
        sum as f64 / pixels.len() as f64
    };
    stage.order(Action::Move(stage.spot([120, 0])));
    stage.ticks(40);
    let lit = world_light(&stage);
    stage.cheat(Cheat::Teleport { at: away });
    let look = |stage: &mut super::bodies::stage::Stage| -> f64 {
        stage.focus(here);
        stage.ticks(1);
        world_light(stage)
    };
    let fading: Vec<f64> = (0..75).map(|_| look(&mut stage)).collect();
    stage.cheat(Cheat::Teleport { at: here });
    let back: Vec<f64> = (0..75).map(|_| look(&mut stage)).collect();
    stage.expect_aloud(0.05);
    let stepped = stage.heard("Hero_Axe.Footsteps") > 0;
    let fogged = fading[74];
    let steps = fading
        .iter()
        .filter(|&&light| light > fogged + 6.0 && light < lit - 6.0)
        .count();
    let returned = (back[74] - lit).abs() < 0.05 * lit;
    expect(
        (stepped, fogged < 0.85 * lit, steps >= 3, returned),
        Expected::contract(
            "footsteps are heard, ground fades gradually into fog, and returns to full light",
            (true, true, true, true),
        ),
    );
}
