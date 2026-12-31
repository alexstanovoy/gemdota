//! One duel on the real server, from the lobby to the result, and what each side of it hears.
use super::ear::{Ear, Heard, times};
use dotaoss_proto::{
    AbilitySlot, Cheat, CreepSide, EntityId, EventKind, HeroId, ItemId, PlayerView, Role,
    ServerMsg, SideRecord, SlotId, Target, Team, UnitKind, UnitView, Vec2, WorldView,
};
use gemdota_audio::Decision;
use gemdota_client::audio::{Sounded, Unheard};
use gemdota_engine::api::{Action, Duration, Input, Perspective, Phase, Purchase};
use gemdota_scratch::Scratch;
use gemdota_testkit::{Client as Seat, ScriptedNetwork, Server};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    sync::OnceLock,
};

/// The duel as it was recorded, and as it was told to the Radiant seat from lobby to result.
pub struct Duel {
    pub recording: Vec<u8>,
    pub seat: ScriptedNetwork,
    /// What the Radiant seat was told, by tick.
    pub told: Vec<(u32, EventKind)>,
    pub chapters: Vec<(&'static str, u32)>,
    pub fiend: EntityId,
    pub lina: EntityId,
}

/// Both seats of a duel while it is played.
pub struct Play {
    pub left: Seat,
    pub right: Seat,
    pub told: Vec<(u32, EventKind)>,
    chapters: Vec<(&'static str, u32)>,
}

impl Play {
    pub fn begin(server: &Server) -> Self {
        let mut left = server.connect("left");
        left.record_network();
        left.until("seated", |app| app.lobby().slot == Some(SlotId::of::<0>()));
        let mut right = server.connect("right");
        // The server tells of each pick by itself only if the next has not been made yet.
        for (seat, pick) in [(0, HeroId::SHADOW_FIEND), (1, HeroId::LINA)] {
            let chooser = [&mut left, &mut right].into_iter().nth(seat);
            let chooser = chooser.expect("one of two seats");
            chooser.until("selection", |app| app.phase() == Phase::Selecting);
            chooser.act(Input::LockIn(pick));
            left.until("the pick", |app| {
                let seats = &app.lobby().seats;
                seats.iter().any(|seat| seat.hero == Some(pick))
            });
        }
        for seat in [&mut left, &mut right] {
            seat.until("opening record", |app| app.phase() == Phase::Playing);
        }
        Self {
            left,
            right,
            told: Vec::new(),
            chapters: Vec::new(),
        }
    }

    pub fn steps(&mut self, count: usize) {
        for _ in 0..count {
            let told = &mut self.told;
            Seat::step_observing(&mut self.left, &mut self.right, |tick| {
                told.extend(tick.facts().map(|f| (f.tick().index(), f.event().clone())));
            });
        }
    }

    fn chapter(&mut self, name: &'static str) {
        let tick = self.left.frame().header().tick;
        self.chapters.push((name, tick));
    }

    pub fn left(&mut self, action: Action) {
        Self::give(&mut self.left, &self.chapters, action);
    }

    pub fn right(&mut self, action: Action) {
        Self::give(&mut self.right, &self.chapters, action);
    }

    fn give(seat: &mut Seat, chapters: &[(&'static str, u32)], action: Action) {
        let stamp = seat.frame().presented();
        let order = format!("{action:?}");
        let given = seat.try_act(Input::Play(stamp, action));
        let chapter = chapters.last().map(|(name, _)| *name);
        given.unwrap_or_else(|e| panic!("{order} during {chapter:?}: {e:?}"));
    }

    /// Put the Radiant hero next to a building of the Dire. Returns what it calls the building.
    fn approach(&mut self, wanted: impl Fn(&UnitView) -> bool) -> Target {
        let building = Self::unit(&mut self.right, &wanted);
        let at = beside(&building, -400, -400);
        self.left(set(Cheat::Teleport { at }));
        self.steps(15);
        Target::Unit(Self::unit(&mut self.left, wanted).id)
    }

    pub fn unit(seat: &mut Seat, wanted: impl Fn(&UnitView) -> bool) -> UnitView {
        let view = seat.frame().snapshot().clone();
        let found = view.units.into_iter().find(|unit| wanted(unit));
        found.expect("the unit the script needs is in sight")
    }
}

pub fn set(cheat: Cheat) -> Action {
    Action::Setup(cheat)
}

pub fn beside(unit: &UnitView, x: i32, y: i32) -> Vec2 {
    Vec2::from_ints((unit.pos.x.raw >> 16) + x, (unit.pos.y.raw >> 16) + y)
}

/// Buy an item at the price the shop asks for it now.
fn buy(seat: &mut Seat, item: ItemId) {
    let at = seat.now();
    let order = {
        let snap = seat.app().snapshot(at);
        let frame = snap.frame.as_ref().expect("a match to buy in");
        let quotes = seat.app().quotes_for(&snap).expect("a shop in reach");
        let price = quotes(item).display_cost();
        Purchase::synthetic(frame.presented(), SlotId::of::<0>(), item, price)
    };
    seat.act(Input::Buy(order));
}

/// The outermost tower of the middle lane.
pub fn middle(team: Team) -> impl Fn(&UnitView) -> bool {
    let tower = match team {
        Team::Radiant => "npc_dota_goodguys_tower1_mid",
        _ => "npc_dota_badguys_tower1_mid",
    };
    move |unit| unit.template.and_then(|template| template.key()) == Some(tower)
}

pub fn duel() -> &'static Duel {
    static DUEL: OnceLock<Duel> = OnceLock::new();
    DUEL.get_or_init(record_duel)
}

fn record_duel() -> Duel {
    let scratch = Scratch::new("sounds");
    let path = scratch.join("match.drp");
    let server = Server::match_cheats_recording(path.clone());
    let mut play = Play::begin(&server);
    let is = |hero| move |unit: &UnitView| unit.hero == Some(hero);

    play.chapter("pregame");
    play.left(set(Cheat::CreepSpawning { on: false }));
    play.steps(90);
    play.chapter("horn");
    play.left(set(Cheat::StartGame));
    play.steps(90);

    play.chapter("shop");
    play.left(set(Cheat::Gold {
        amount: dotaoss_proto::CheatGold::of::<3000>(),
    }));
    play.right(set(Cheat::Gold {
        amount: dotaoss_proto::CheatGold::of::<5000>(),
    }));
    play.steps(2);
    for item in ["item_tango", "item_magic_wand"] {
        buy(
            &mut play.left,
            ItemId::from_key(item).expect("a stock item"),
        );
        play.steps(45);
    }
    play.left(set(Cheat::Levels { count: 9 }));
    play.right(set(Cheat::Levels { count: 9 }));
    play.steps(2);
    for (slot, fiend, lina) in [(0, 4, 4), (1, 0, 4)] {
        let learn = Action::Learn(AbilitySlot::new(slot).expect("valid slot"));
        for level in 0..4 {
            if level < fiend {
                play.left(learn);
            }
            if level < lina {
                play.right(learn);
            }
            play.steps(2);
        }
    }
    play.steps(60);

    // Lina alone at her own fountain, a map away from every Radiant eye.
    play.chapter("fog");
    let home = Play::unit(&mut play.right, is(HeroId::LINA));
    for slot in [0, 1] {
        play.right(Action::Cast(
            AbilitySlot::new(slot).expect("valid slot"),
            Target::Pos(beside(&home, 100, 0)),
        ));
        play.steps(45);
    }

    // Both step out into the river, between the towers and out of their reach.
    play.chapter("meeting");
    let tower = Play::unit(&mut play.left, middle(Team::Radiant));
    let at = beside(&tower, 950, 800);
    play.left(set(Cheat::Teleport { at }));
    let at = beside(&tower, 1300, 800);
    play.right(set(Cheat::Teleport { at }));
    play.steps(30);
    // A handle means something only to the side it was given to.
    let fiend = Play::unit(&mut play.left, is(HeroId::SHADOW_FIEND)).id;
    let lina = Play::unit(&mut play.left, is(HeroId::LINA)).id;
    let foe = Play::unit(&mut play.right, is(HeroId::SHADOW_FIEND)).id;
    let own = Play::unit(&mut play.right, is(HeroId::LINA)).id;

    play.chapter("blows");
    play.left(Action::Attack(Target::Unit(lina)));
    play.right(Action::Attack(Target::Unit(foe)));
    play.steps(150);

    play.chapter("spells");
    play.left(set(Cheat::Refresh));
    play.right(set(Cheat::Refresh));
    play.steps(2);
    play.left(Action::Cast(AbilitySlot::of::<0>(), Target::None));
    let spot = Play::unit(&mut play.right, is(HeroId::SHADOW_FIEND)).pos;
    play.right(Action::Cast(AbilitySlot::of::<0>(), Target::Pos(spot)));
    // A hero that still speaks of its spell has no boast to spare for a kill.
    play.steps(150);

    play.chapter("first blood");
    play.right(set(Cheat::SetVitals {
        target: Target::Unit(own),
        vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::of::<1>()),
    }));
    play.steps(2);
    play.left(Action::Attack(Target::Unit(lina)));
    play.steps(180);

    play.chapter("creeps");
    let hero = Play::unit(&mut play.left, is(HeroId::SHADOW_FIEND));
    let at = beside(&hero, 150, 0);
    play.left(set(Cheat::CreateCreeps { enemy: true, at }));
    play.steps(45);
    let creep = Play::unit(&mut play.left, |unit| {
        unit.kind == UnitKind::CreepMelee && unit.team == Team::Dire
    });
    let target = Target::Unit(creep.id);
    play.left(set(Cheat::SetVitals {
        target,
        vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::of::<1>()),
    }));
    play.steps(2);
    play.left(Action::Attack(target));
    play.steps(120);
    play.left(set(Cheat::KillCreeps {
        which: CreepSide::All,
    }));

    play.chapter("buyback");
    play.right(Action::Buyback);
    play.steps(90);

    // Lina comes back for the player, who pays to return as well.
    play.chapter("revenge");
    let hero = Play::unit(&mut play.left, is(HeroId::SHADOW_FIEND));
    let at = beside(&hero, 350, 0);
    play.right(set(Cheat::Teleport { at }));
    play.left(set(Cheat::Gold {
        amount: dotaoss_proto::CheatGold::of::<5000>(),
    }));
    play.steps(15);
    play.left(set(Cheat::SetVitals {
        target: Target::Unit(fiend),
        vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::of::<1>()),
    }));
    play.steps(2);
    let foe = Play::unit(&mut play.right, is(HeroId::SHADOW_FIEND)).id;
    play.right(Action::Attack(Target::Unit(foe)));
    play.steps(180);
    play.left(Action::Buyback);
    play.right(set(Cheat::Teleport { at: home.pos }));
    play.steps(60);

    play.chapter("siege");
    let target = play.approach(middle(Team::Dire));
    play.left(Action::Attack(target));
    play.steps(75);
    play.left(set(Cheat::Destroy { target }));
    play.steps(120);

    play.chapter("night");
    play.left(set(Cheat::TimeOfDay { night: true }));
    play.steps(90);

    play.chapter("result");
    let target = play.approach(|unit| unit.kind == UnitKind::Ancient && unit.team == Team::Dire);
    play.left(set(Cheat::Destroy { target }));
    play.left.act(Input::EndTurn);
    play.right.act(Input::EndTurn);
    let over = |phase| matches!(phase, Phase::Ended(_));
    play.left.until("the result", |app| over(app.phase()));

    let seat = play.left.take_network();
    let Play { told, chapters, .. } = play;
    drop(server);
    let recording = fs::read(&path).expect("read the recording");
    Duel {
        recording,
        seat,
        told,
        chapters,
        fiend,
        lina,
    }
}

/// What one listener heard of the whole duel.
pub struct Listening {
    pub heard: Heard,
    /// The loudest sample while each chapter was on screen.
    pub loudest: BTreeMap<&'static str, f32>,
    pub unheard: Vec<Unheard>,
    pub errors: u64,
}

/// Before the match has a clock.
pub const DRAFT: &str = "draft";
/// Frames to listen to the result for.
const AFTERMATH: usize = 120;

/// The ticks of a chapter.
pub fn chapter(name: &str) -> Range<u32> {
    let chapters = &duel().chapters;
    let index = chapters.iter().position(|(chapter, _)| *chapter == name);
    let index = index.unwrap_or_else(|| panic!("a chapter called {name}"));
    let end = chapters.get(index + 1).map_or(u32::MAX, |(_, from)| *from);
    chapters[index].1..end
}

/// What the Radiant seat was shown, tick by tick.
fn views() -> impl Iterator<Item = WorldView> {
    let packets = duel().seat.deliveries(|_| Duration::from_nanos(0));
    packets.filter_map(|(_, packet)| match message(packet)? {
        ServerMsg::Tick(record) => Some(record.view),
        _ => None,
    })
}

/// A unit as the Radiant seat first saw it.
pub fn first_seen(wanted: impl Fn(&UnitView) -> bool) -> UnitView {
    let mut units = views().flat_map(|view| view.units);
    let found = units.find(|unit| wanted(unit));
    found.expect("a unit the Radiant seat saw")
}

/// A row of the board as the Radiant seat first saw it so.
pub fn first_row(wanted: impl Fn(&PlayerView) -> bool) -> PlayerView {
    let mut rows = views().flat_map(|view| view.players);
    let found = rows.find(|row| wanted(row));
    found.expect("a row the Radiant seat saw")
}

/// The units the Radiant seat was shown, by tick.
pub fn shown() -> BTreeMap<u32, BTreeSet<u64>> {
    views()
        .map(|view| {
            let units = view.units.iter().map(|unit| u64::from(unit.id.index()));
            (view.tick.index(), units.collect())
        })
        .collect()
}

pub fn chapter_at(tick: u32) -> &'static str {
    let begun = |(_, from): &&(&str, u32)| *from <= tick;
    let chapters = duel().chapters.iter().rev();
    chapters
        .clone()
        .find(begun)
        .map_or(DRAFT, |(name, _)| *name)
}

impl Listening {
    /// Play the whole duel with the camera on the hero that `eyes` choose for each chapter. Who
    /// plays has eyes for their own.
    fn follow(mut ear: Ear, eyes: impl Fn(&str) -> Option<SlotId>) -> Self {
        let mut loudest = BTreeMap::new();
        let mut left = AFTERMATH;
        for _ in 0..4000 {
            if left == 0 {
                break;
            }
            ear.frame();
            let chapter = chapter_at(ear.tick());
            ear.watch(eyes(chapter));
            let peak: &mut f32 = loudest.entry(chapter).or_default();
            *peak = peak.max(std::mem::take(&mut ear.peak));
            left -= usize::from(matches!(ear.client.phase(), Phase::Ended(_)));
        }
        Self {
            heard: ear.heard,
            loudest,
            unheard: ear.client.take_unheard(),
            errors: ear.client.audio_errors(),
        }
    }

    pub fn during(&self, chapter: &str) -> Heard {
        let within = |(tick, _): &&(u32, Sounded)| chapter_at(*tick) == chapter;
        self.heard.iter().filter(within).cloned().collect()
    }

    pub fn times(&self, event: &str) -> usize {
        times(&self.heard, event)
    }

    /// Sounds the mixer meant to play and could not.
    pub fn lost(&self) -> Vec<&Unheard> {
        let lost = |why: &Decision| {
            matches!(
                why,
                Decision::Expired | Decision::Stolen | Decision::DecodeFailed(_)
            )
        };
        self.unheard.iter().filter(|u| lost(&u.why)).collect()
    }
}

/// The duel as its Radiant player hears it live, from the packets the server sent them.
pub fn live() -> &'static Listening {
    static LIVE: OnceLock<Listening> = OnceLock::new();
    LIVE.get_or_init(|| {
        let pause = Duration::from_nanos(1_500_000_000);
        Listening::follow(Ear::in_seat(u32::MAX, pause), |_| None)
    })
}

/// The recording of the duel, watched from `side`.
pub fn watching(side: Perspective) -> &'static Listening {
    static SIDES: [OnceLock<Listening>; 3] = [const { OnceLock::new() }; 3];
    let index = match side {
        Perspective::Team(Team::Radiant) => 0,
        Perspective::Team(_) => 1,
        Perspective::Spectator => 2,
    };
    SIDES[index].get_or_init(|| {
        let mut ear = Ear::at_menu();
        ear.open(duel().recording.clone(), side);
        // A spectator goes where the action is.
        let late =
            |chapter: &str| ["creeps", "revenge", "siege", "night", "result"].contains(&chapter);
        let eyes = |chapter: &str| match side {
            Perspective::Team(Team::Radiant) => SlotId::of::<0>(),
            Perspective::Team(_) => SlotId::of::<1>(),
            Perspective::Spectator => SlotId::new(u8::from(!late(chapter))).expect("valid slot"),
        };
        Listening::follow(ear, |chapter| Some(eyes(chapter)))
    })
}

pub const RADIANT: Perspective = Perspective::Team(Team::Radiant);
pub const DIRE: Perspective = Perspective::Team(Team::Dire);

impl Ear {
    /// Take the Radiant seat of the duel until `end`, on the very packets its player was sent. The
    /// lobby and the draft were over at once, so each word of them is given a `pause` to be heard.
    pub fn in_seat(end: u32, pause: Duration) -> Self {
        let mut ear = Self::at_menu();
        ear.greet();
        ear.deliver(&duel().seat, 0..end, pause);
        ear
    }

    /// Say hello to a server.
    pub fn greet(&mut self) {
        let at = self.now();
        let hello = Input::Connect {
            name: "left".into(),
            role: Role::Player,
        };
        self.client.input(at, hello).expect("say hello");
    }

    /// Let the packets that a seat was sent arrive from now on, and of the match only `ticks`. No
    /// time is lost on those before.
    pub fn deliver(&mut self, seat: &ScriptedNetwork, ticks: Range<u32>, pause: Duration) {
        let mut packets = seat.deliveries(|_| Duration::from_nanos(0)).peekable();
        let mut last = packets.peek().expect("a match").0.nanos();
        let (mut due, mut playing) = (self.now().nanos(), false);
        for (stamp, packet) in packets {
            due += if playing { 0 } else { pause.nanos() };
            let since = stamp.nanos() - std::mem::replace(&mut last, stamp.nanos());
            match message(packet) {
                Some(ServerMsg::MatchStart { .. }) => playing = true,
                Some(ServerMsg::Tick(record)) if record.tick.index() >= ticks.end => break,
                Some(ServerMsg::Tick(record)) if record.tick.index() < ticks.start => continue,
                _ => {}
            }
            due += since;
            self.wire.push_back((due, packet.to_vec()));
        }
    }

    /// The Radiant seat while nothing goes on around it, and the last tick the server told it.
    pub fn in_quiet() -> (Self, SideRecord) {
        let mut ear = Self::in_seat(chapter("fog").start + 30, Duration::from_nanos(100_000_000));
        let ticks = ear.wire.iter().rev().map(|(_, packet)| message(packet));
        let last = ticks
            .flatten()
            .find_map(|message| match message {
                ServerMsg::Tick(record) => Some(*record),
                _ => None,
            })
            .expect("a tick of the match");
        ear.catch_up();
        (ear, last)
    }
}

pub fn message(packet: &[u8]) -> Option<ServerMsg> {
    dotaoss_proto::decode_payload(packet.get(4..)?).ok()
}
